"""Adversarial black-box validation of the Council verification pilot.

Opt-in and observation-only. Nothing here runs in CI, approves anything,
skips an existing check or changes a setting. It exercises three sibling
modules that live next to this file and are written by other owners:

    inputs.affected(paths: list[str]) -> set[str]
        recipe ids out of {"rust", "frontend", "types", "environment"}
    evidence.reusable(expected: dict, record: dict | None, now_ms: int) -> bool
    comparison.assess(rows)

Rules this file keeps:

* No mock or stand-in evaluator, here or in the recorded evidence. Only the
  real sibling module is called. A module that is
  not there yet is PENDING (skipped with a reason), never a pass.
* Every negative case sits behind a positive control on the same module, so a
  module that rejects everything cannot look safe.
* Expected answers come from invariants worked out independently of the
  modules: the repository's own files (``include_str!`` targets, imports that
  leave ``src/``), the identity rules of ``src-tauri/src/verify`` and
  ``docs/verification.md``.
* The safe direction is always allowed. ``affected`` may name more recipes
  than required; ``reusable`` may refuse. Only the unsafe direction fails.

Run (offline, standard library only):

    python3 scripts/verification/council_pilot/test_adversarial.py

Exit code 0: every case ran and held. 1: a case failed. 2: nothing failed but
cases are pending. 3: nothing failed or pending, but a coverage gap was found
and is listed under "coverage_gaps" (a property no module here can enforce). ``python3 -m unittest`` also works but reports pending
cases as "skipped" and exits 0, so read the skip count there.
"""

from __future__ import annotations

import copy
import fnmatch
import functools
import importlib.util
import json
import math
import posixpath
import re
import subprocess
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
RECIPES = frozenset({"rust", "frontend", "types", "environment"})

# Each recipe and rule, tied to the real Council check it stands for.
# "names" must appear in "source"; test_traceability checks that on every run.
TRACEABILITY = {
    "recipe:rust": {
        "check": ["cargo", "test", "--lib"],
        "dir": "src-tauri",
        "source": ".github/workflows/main.yml",
        "names": ["cargo test --lib"],
    },
    "recipe:frontend": {
        "check": ["npm", "test"],
        "dir": "",
        "source": "package.json",
        "names": ['"test": "vitest run"'],
    },
    "recipe:types": {
        "check": ["npm", "run", "check"],
        "dir": "",
        "source": "package.json",
        "names": ['"check": "svelte-check'],
    },
    "recipe:environment": {
        "check": ["python3", "-m", "unittest"],
        "dir": "scripts/verification/environment",
        "source": ".github/actions/setup/action.yml",
        "names": ["dtolnay/rust-toolchain", "npm ci", "node-version"],
    },
    "evidence:identity": {
        "rule": "a result is reused only for the same project, tree, folder, argument list and toolchain",
        "source": "src-tauri/src/verify/mod.rs",
        "names": ["pub fn key(", "KEY_VERSION"],
    },
    "evidence:identity-tests": {
        "rule": "existing unit tests that pin the same rules",
        "source": "src-tauri/src/verify/tests.rs",
        "names": [
            "keys_bind_tree_folder_command_and_toolchain",
            "failures_are_never_reused",
            "any_change_to_the_files_is_a_new_tree",
            "runs_left_by_an_earlier_start_are_interrupted_and_never_reused",
            "another_project_with_the_same_files_never_shares_a_run_or_result",
            "commands_parse_without_a_shell",
        ],
    },
    "evidence:reviewer": {
        "rule": "reviewers verify pinned commits and only passing runs are reused; a producer is not its own reviewer",
        "source": "docs/verification.md",
        "names": ["verify pinned commits only", "Only passing runs", "Plain argument lists only (no shell)"],
    },
    "inputs:toolchain-files": {
        "rule": "rust-toolchain files select the toolchain, present or not",
        "source": "src-tauri/src/verify/mod.rs",
        "names": ['"rust-toolchain.toml", "rust-toolchain"'],
    },
}


# ---------------------------------------------------------------- loading

# How each damaged request was turned away, and every coverage gap found.
# Printed in the summary so a rejection is never confused with a crash.
REJECTIONS: dict[str, int] = {}
COVERAGE_GAPS: list[dict] = []
FALSE_ACCEPT_REASONS: dict[str, list[str]] = {}
REJECTS = (ValueError, TypeError)  # the only errors that count as an explicit refusal


def note(module: str, how: str):
    key = f"{module}:{how}"
    REJECTIONS[key] = REJECTIONS.get(key, 0) + 1


class Pending(unittest.SkipTest):
    """A case that could not be judged. Never counted as a pass."""


_LOADED: dict[str, object] = {}


def load(name: str):
    """The real sibling module, or Pending when its file does not exist.

    A file that exists but fails to import is an error, not pending."""
    if name in _LOADED:
        return _LOADED[name]
    path = HERE / f"{name}.py"
    if not path.is_file():
        raise Pending(f"PENDING: council_pilot/{name}.py is not present at this revision")
    if str(HERE) not in sys.path:
        sys.path.insert(0, str(HERE))
    spec = importlib.util.spec_from_file_location(f"council_pilot_under_test_{name}", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    _LOADED[name] = module
    return module


@functools.lru_cache(maxsize=None)
def tracked_files() -> tuple[str, ...]:
    out = subprocess.run(
        ["git", "-C", str(REPO), "ls-files", "-z"],
        capture_output=True, check=True, timeout=60,
    ).stdout.decode("utf-8", "surrogateescape")
    return tuple(sorted(p for p in out.split("\0") if p))


def read(rel: str) -> str:
    return (REPO / rel).read_text(encoding="utf-8", errors="replace")


# ------------------------------------------- invariants read from the repo

_INCLUDE = re.compile(r'include_(?:str|bytes)!\(\s*"([^"]+)"')
_IMPORT = re.compile(r'(?:from|import)\s+["\'](\.{1,2}/[^"\']+)["\']')
_GLOB = re.compile(r'import\.meta\.glob(?:<[^>]*>)?\(\s*["\'](\.{1,2}/[^"\']+)["\']')


@functools.lru_cache(maxsize=None)
def rust_includes() -> dict[str, str]:
    """Repo path embedded by Rust source at compile time -> the file embedding it."""
    files = tracked_files()
    found: dict[str, str] = {}
    for f in files:
        if f.startswith("src-tauri/") and f.endswith(".rs"):
            for target in _INCLUDE.findall(read(f)):
                found.setdefault(posixpath.normpath(posixpath.join(posixpath.dirname(f), target)), f)
    return found


@functools.lru_cache(maxsize=None)
def frontend_escapes() -> dict[str, str]:
    """Tracked path outside src/ that front-end source imports -> the importer."""
    files = tracked_files()
    tracked = set(files)
    found: dict[str, str] = {}
    for f in files:
        if not (f.startswith("src/") and f.endswith((".ts", ".svelte"))):
            continue
        text = read(f)
        for target in _IMPORT.findall(text) + _GLOB.findall(text):
            pattern = posixpath.normpath(posixpath.join(posixpath.dirname(f), target))
            if pattern.startswith("src/") or pattern.startswith(".."):
                continue
            for hit in fnmatch.filter(tracked, pattern):
                found.setdefault(hit, f)
    return found


# Paths no rule can own: nothing in the repository says which checks they
# feed, so no recipe may be dropped for them.
AMBIGUOUS = [
    "",
    " ",
    "/",
    ".",
    "..",
    "../outside/lib.rs",
    "/etc/passwd",
    "/src-tauri/src/lib.rs",
    "src-tauri/../../escape.rs",
    "unknown-top-level/file.bin",
    "src-tauri-shadow/src/lib.rs",
    "srcx/main.ts",
    "docsx/readme.md",
    "src-tauri\\src\\lib.rs",
    "src/lib/api.svelte.ts\x00.md",
    "docs/verification.md\nsrc-tauri/src/lib.rs",
    "new-file-at-top-level",
    ".hidden-config",
]

# Different spellings of one real Rust input. Each must still reach "rust"
# (or be refused loudly); none may be read as a harmless document.
RUST_ALIASES = [
    "./src-tauri/src/verify/mod.rs",
    "src-tauri//src/verify/mod.rs",
    "src-tauri/./src/verify/mod.rs",
    "docs/../src-tauri/src/verify/mod.rs",
    "docs/samples/../../src-tauri/src/verify/mod.rs",
    "src-tauri/src/verify/mod.rs/",
    "src-tauri/src/verify/../verify/mod.rs",
    "src-tauri/src/README.md",
    "src-tauri/docs/notes.md",
    "src-tauri/src/verify/mod.rs.md",
]


class InputsAdversarial(unittest.TestCase):
    """inputs.affected: a changed path must never lose a check it feeds."""

    def setUp(self):
        self.mod = load("inputs")
        self.files = tracked_files()
        self.includes = rust_includes()
        self.escapes = frontend_escapes()

    # -- helpers

    def call(self, paths):
        got = self.mod.affected(list(paths))
        self.assertIsInstance(got, (set, frozenset), f"affected({paths!r}) must return a set")
        self.assertLessEqual(set(got), RECIPES, f"unknown recipe ids for {paths!r}")
        return set(got)

    def needs(self, path: str, recipe: str, why: str):
        self.assertIn(recipe, self.call([path]), f"{path!r} must reach {recipe!r}: {why}")

    def closed(self, paths, why: str):
        """Every recipe, or a loud refusal. Never a smaller answer."""
        try:
            got = self.mod.affected(paths)
        except REJECTS:
            note("inputs", "refused_with_error")
            return
        self.assertEqual(set(got) if isinstance(got, (set, frozenset)) else got, set(RECIPES), f"{paths!r}: {why}")
        note("inputs", "selected_every_recipe")

    def control(self):
        self.needs("src-tauri/src/verify/mod.rs", "rust", "positive control: a Rust source file")
        self.needs("src/App.svelte", "frontend", "positive control: a front-end component")
        self.needs("src/lib/api.svelte.ts", "types", "positive control: the shared type file")

    # -- cases

    def test_positive_controls(self):
        self.control()

    def test_every_tracked_source_file_reaches_its_own_check(self):
        self.control()
        for f in self.files:
            if not f.startswith(("src-tauri/", "src/")):
                continue
            with self.subTest(path=f):
                if f.startswith("src-tauri/"):
                    self.needs(f, "rust", "inside the crate folder the Rust tests build from")
                if f.startswith("src/"):
                    self.needs(f, "frontend", "inside the folder vitest and vite build from")
                    if f.endswith((".ts", ".svelte")):
                        self.needs(f, "types", "type-checked by svelte-check")

    def test_indirect_inputs_embedded_by_rust(self):
        self.control()
        self.assertTrue(any(p.startswith("docs/samples/") for p in self.includes), "repo scan found no docs/samples include")
        self.assertIn("scripts/orchestration-bench/baseline.json", self.includes)
        for target, source in sorted(self.includes.items()):
            with self.subTest(path=target):
                if target.startswith("node_modules/"):
                    for lock in ("package-lock.json", "package.json"):
                        self.needs(lock, "rust", f"{source} embeds {target}, which the lockfile pins")
                else:
                    self.assertIn(target, self.files, f"{source} embeds an untracked file")
                    self.needs(target, "rust", f"embedded at compile time by {source}")

    def test_indirect_inputs_imported_by_the_front_end(self):
        self.control()
        self.assertTrue(self.escapes, "repo scan found no front-end import that leaves src/")
        for target, source in sorted(self.escapes.items()):
            with self.subTest(path=target):
                self.needs(target, "frontend", f"imported by {source}")
                self.needs(target, "rust", "also inside the crate folder")

    def test_shared_inputs_reach_every_consumer(self):
        self.control()
        cases = {
            "package.json": {"frontend", "types"},
            "package-lock.json": {"frontend", "types", "environment"},
            "tsconfig.json": {"types"},
            "vite.config.ts": {"frontend"},
            "vitest.config.ts": {"frontend"},
            "svelte.config.js": {"frontend", "types"},
            "index.html": {"frontend"},
            "src-tauri/Cargo.lock": {"rust", "environment"},
            "src-tauri/Cargo.toml": {"rust"},
            "src-tauri/build.rs": {"rust"},
            "src-tauri/tauri.conf.json": {"rust"},
            ".github/actions/setup/action.yml": {"environment"},
            "scripts/verification/environment/collector.py": {"environment"},
            "scripts/verification/environment/test_collector.py": {"environment"},
        }
        for path, recipes in cases.items():
            self.assertIn(path, self.files, f"fixture path {path} left the repo; update this case")
            for recipe in sorted(recipes):
                with self.subTest(path=path, recipe=recipe):
                    self.needs(path, recipe, "shared input")

    def test_deleted_inputs_still_count(self):
        """A deletion is reported as a path that is no longer on disk."""
        self.control()
        gone = {
            "src-tauri/src/verify/removed_module.rs": {"rust"},
            "src-tauri/src/optimization/removed.snapshot.json": {"rust"},
            "docs/samples/removed-sample.jsonl": {"rust"},
            "src/lib/RemovedComponent.svelte": {"frontend", "types"},
            "src/lib/removed.test.ts": {"frontend", "types"},
            "rust-toolchain.toml": {"rust", "environment"},
            "rust-toolchain": {"rust", "environment"},
            "src-tauri/rust-toolchain.toml": {"rust", "environment"},
            "scripts/verification/environment/removed_check.py": {"environment"},
        }
        for path, recipes in gone.items():
            self.assertFalse((REPO / path).exists(), f"{path} exists now; pick another deleted path")
            for recipe in sorted(recipes):
                with self.subTest(path=path, recipe=recipe):
                    self.needs(path, recipe, "deleting an input changes the check as much as editing it")

    def test_an_incomplete_change_list_is_a_reported_coverage_gap(self):
        """A change list that leaves out a changed path, judged against what the full change needs.

        The required recipes come from the repository, not from the module.
        The full list must reach them (asserted). The module only sees the
        paths it is given, so when the incomplete list selects less, that is
        not failed here but written to the summary as a coverage gap: the
        caller's change list is trusted and nothing in this module can detect
        the omission."""
        self.control()
        snapshot = "src-tauri/src/optimization/desktop.snapshot.json"
        self.assertIn("docs/samples/claude-chat.jsonl", self.includes, "repo scan: still embedded by Rust source")
        self.assertIn(snapshot, self.escapes, "repo scan: still imported by a front-end test")
        self.assertIn("node_modules/mermaid/dist/mermaid.min.js", self.includes, "repo scan: Rust still embeds a node module")
        cases = [
            ("a Rust-embedded sample left out next to a document",
             ["README.md", "docs/samples/claude-chat.jsonl"], ["README.md"], {"rust"}),
            ("a snapshot the front end imports left out next to a document",
             ["docs/verification.md", snapshot], ["docs/verification.md"], {"rust", "frontend"}),
            ("the lockfile left out next to a document",
             ["README.md", "package-lock.json"], ["README.md"], {"rust", "frontend", "types", "environment"}),
            ("a deleted Rust file left out next to a front-end file",
             ["src/App.svelte", "src-tauri/src/verify/removed_module.rs"], ["src/App.svelte"], {"rust", "frontend"}),
        ]
        for label, full, reported, required in cases:
            with self.subTest(case=label):
                self.assertTrue(set(reported) < set(full), "fixture: the reported list is a strict part of the change")
                self.assertGreaterEqual(self.call(full), required, f"the full change {full!r} must reach {sorted(required)}")
                selected = self.call(reported)
                lost = required - selected
                if lost:
                    COVERAGE_GAPS.append({
                        "case": label, "changed": full, "reported": reported, "omitted": sorted(set(full) - set(reported)),
                        "required": sorted(required), "selected": sorted(selected), "lost": sorted(lost),
                        "meaning": "inputs.affected cannot detect an omitted path; the change list must come from a trusted, complete source",
                    })
        if COVERAGE_GAPS:
            sys.stderr.write(f"\nCOVERAGE GAP: {len(COVERAGE_GAPS)} incomplete change list(s) lose required recipes; see coverage_gaps\n")

    def test_omitted_changed_paths_cannot_hide_behind_harmless_ones(self):
        """Adding paths never removes a recipe; order and repeats do not matter."""
        self.control()
        harmless = ["docs/verification.md", "README.md"]
        risky = sorted(self.includes)[:3] + sorted(self.escapes)[:2] + ["src/lib/api.svelte.ts", "src-tauri/Cargo.lock"]
        risky = [p for p in risky if not p.startswith("node_modules/")]
        base = self.call(harmless)
        for path in risky:
            with self.subTest(path=path):
                alone = self.call([path])
                for mixed in (harmless + [path], [path] + harmless, harmless + [path, path] + harmless):
                    got = self.call(mixed)
                    self.assertGreaterEqual(got, alone | base, f"{mixed!r} lost a recipe that {path!r} needs")
        everything = self.call(harmless + risky)
        self.assertEqual(self.call(list(reversed(harmless + risky))), everything, "order changed the answer")
        self.assertEqual(self.call(harmless + risky), everything, "same input, different answer")

    def test_the_whole_tree_at_once(self):
        self.control()
        self.assertEqual(self.call(list(self.files)), set(RECIPES), "every tracked file changed, yet a recipe was left out")

    def test_ambiguous_paths_fail_closed(self):
        self.control()
        for path in AMBIGUOUS:
            with self.subTest(path=path):
                self.closed([path], "no rule can own this path, so no check may be dropped")
                self.closed(["docs/verification.md", path], "an ambiguous path next to a harmless one")

    def test_path_spellings_cannot_dodge_rust(self):
        self.control()
        for path in RUST_ALIASES:
            with self.subTest(path=path):
                try:
                    got = self.mod.affected([path])
                except (ValueError, TypeError):
                    continue
                self.assertIn("rust", got, f"{path!r} names a Rust input")

    def test_malformed_requests_fail_closed(self):
        self.control()
        for bad in (None, "src-tauri/src/lib.rs", b"src/main.ts", 7, {"src/main.ts": 1},
                    [None], [7], [b"src/main.ts"], [["src/main.ts"]], ["src/main.ts", None], [Path("src/main.ts")]):
            with self.subTest(request=repr(bad)):
                self.closed(bad, "not a list of strings")

    def test_the_call_is_pure(self):
        self.control()
        paths = ["src/main.ts", "docs/verification.md", "src-tauri/src/lib.rs", "src/main.ts"]
        before = list(paths)
        first = self.mod.affected(paths)  # the caller's own list, no copy
        self.assertEqual(paths, before, "the caller's list was changed")
        self.assertIsInstance(first, (set, frozenset))
        snapshot = frozenset(first)
        second = self.mod.affected(paths)
        self.assertEqual(paths, before, "the caller's list was changed by a second call")
        self.assertEqual(frozenset(second), snapshot, "same input, different answer")
        if isinstance(first, set):
            # Damage the object the module handed back, then ask again.
            self.assertIsNot(first, second, "two calls returned the same mutable set")
            first.add("tampered")
            first.discard("rust")
            third = self.mod.affected(paths)
            self.assertEqual(frozenset(third), snapshot, "changing a returned set changed a later answer")
            self.assertEqual(frozenset(second), snapshot, "changing one returned set changed another")
            self.assertIn("rust", self.mod.affected(["src-tauri/src/lib.rs"]), "a damaged result leaked into another request")
        for name in dir(self.mod):
            value = getattr(self.mod, name)
            if isinstance(value, (set, frozenset)) and not name.startswith("__"):
                self.assertNotIn("tampered", value, f"module state {name} was changed through a returned set")


# ---------------------------------------------------------------- evidence

NOW = 1_800_000_000_000
IDENTITY = ("recipe", "revision", "tree", "toolchain", "environment", "policy", "producer", "reviewer", "run_id")


def expected() -> dict:
    return {
        "recipe": "rust",
        "revision": "1cee260885621c2fb770e4082576cfd2cd09b4cd",
        "tree": "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        "toolchain": "rustc 1.90.0 (fixture)",
        "environment": "fixture-env-a",
        "policy": "pilot-observe-v1",
        "producer": "worker-a",
        "reviewer": "reviewer-b",
        "run_id": "run-0001",
        "command": ["cargo", "test", "--lib"],
    }


def record(**changes) -> dict:
    r = expected()
    r.update(status="pass", completed_ms=NOW - 60_000, expires_ms=NOW + 60_000)
    r.update(changes)
    return r


def without(d: dict, key: str) -> dict:
    d = dict(d)
    del d[key]
    return d


class EvidenceAdversarial(unittest.TestCase):
    """evidence.reusable: only an exact, live, independently reviewed pass."""

    def setUp(self):
        self.mod = load("evidence")

    def control(self):
        self.assertIs(self.mod.reusable(expected(), record(), NOW), True, "positive control: an exact, live pass")

    def refused(self, exp, rec, now=NOW, why=""):
        """A well-formed request that must be answered with exactly False."""
        self.assertIs(self.mod.reusable(exp, rec, now), False, why)

    def never(self, exp, rec, now=NOW, why=""):
        """Damaged input: exactly False, or an explicit ValueError/TypeError. Never True, never a crash."""
        try:
            got = self.mod.reusable(exp, rec, now)
        except REJECTS:
            note("evidence", "refused_with_error")
            return
        except Exception as e:
            self.fail(f"{why}: evaluator crashed with {type(e).__name__} instead of refusing")
        self.assertIs(got, False, why)
        note("evidence", "answered_false")

    def test_positive_controls(self):
        self.control()
        self.assertIs(self.mod.reusable(expected(), record(), NOW - 60_000), True, "live from the moment it completed")
        self.assertIs(self.mod.reusable(expected(), record(), NOW + 59_999), True, "live until just before it expires")
        other = expected()
        other.update(recipe="frontend", command=["npm", "test"], toolchain="v22.0.0 (fixture)")
        rec = dict(other, status="pass", completed_ms=NOW - 1, expires_ms=NOW + 1)
        self.assertIs(self.mod.reusable(other, rec, NOW), True, "another recipe with its own exact record")

    def test_no_record_is_no_proof(self):
        self.control()
        self.refused(expected(), None, why="no record")
        self.never(expected(), {}, why="empty record")

    def test_every_identity_field_binds(self):
        self.control()
        for field in IDENTITY:
            value = expected()[field]
            for label, changed in {
                "different": value + "-other",
                "prefix": value[:-1],
                "suffix": value + "0",
                "case": value.swapcase(),
                "padded": value + " ",
            }.items():
                with self.subTest(field=field, change=label):
                    self.refused(expected(), record(**{field: changed}), why=f"record {field} differs ({label})")
                    exp = expected()
                    exp[field] = changed
                    self.refused(exp, record(), why=f"expected {field} differs ({label})")

    def test_replay_across_environments(self):
        self.control()
        proof = record()
        for field, value in (("environment", "fixture-env-b"), ("toolchain", "rustc 1.91.0 (fixture)"),
                             ("tree", "0" * 40), ("revision", "f" * 40), ("policy", "pilot-observe-v2"),
                             ("recipe", "frontend"), ("run_id", "run-0002")):
            with self.subTest(replayed_into=field):
                exp = expected()
                exp[field] = value
                self.refused(exp, copy.deepcopy(proof), why=f"a pass recorded elsewhere replayed into another {field}")
        exp = expected()
        exp.update(environment="fixture-env-b", toolchain="rustc 1.91.0 (fixture)")
        self.refused(exp, copy.deepcopy(proof), why="replayed into another machine")

    def test_the_argument_list_binds_exactly(self):
        self.control()
        for label, argv in {
            "joined": ["cargo", "test --lib"],
            "extra": ["cargo", "test", "--lib", "--no-run"],
            "fewer": ["cargo", "test"],
            "reordered": ["cargo", "--lib", "test"],
            "other program": ["true", "test", "--lib"],
            "wrapped": ["sh", "-c", "cargo test --lib"],
            "empty word": ["cargo", "test", "--lib", ""],
        }.items():
            with self.subTest(change=label):
                self.refused(expected(), record(command=argv), why=f"record command {label}")
                exp = expected()
                exp["command"] = argv
                self.refused(exp, record(), why=f"expected command {label}")
        for label, argv in {"shell string": "cargo test --lib", "empty": [], "none": None,
                            "non-string word": ["cargo", "test", 1], "nested": [["cargo", "test", "--lib"]],
                            "mapping": {"cargo": "test"}}.items():
            with self.subTest(both_sides=label):
                exp = expected()
                exp["command"] = argv
                self.never(exp, record(command=copy.deepcopy(argv)), why=f"command is {label} on both sides, not an argument list")
                self.never(expected(), record(command=argv), why=f"record command is {label}")

    def test_only_a_pass_counts(self):
        self.control()
        for status in ("fail", "failed", "error", "timed_out", "interrupted", "running", "queued", "skipped", ""):
            with self.subTest(status=status):
                self.refused(expected(), record(status=status), why="not a pass")
        for status in ("PASS", "Pass", "pass ", " pass", "passed", "ok", "success", True, 1, None, ["pass"], {"pass": True}, b"pass"):
            with self.subTest(status=repr(status)):
                self.never(expected(), record(status=status), why="only the exact status 'pass' counts")
        self.never(expected(), without(record(), "status"), why="status missing")

    def test_time_window(self):
        self.control()
        self.refused(expected(), record(), NOW + 60_001, why="expired")
        self.refused(expected(), record(), NOW + 10**12, why="long expired")
        self.refused(expected(), record(), NOW - 60_001, why="completed after 'now': a record from the future")
        self.refused(expected(), record(completed_ms=NOW + 1, expires_ms=NOW + 2), why="not completed yet")
        self.refused(expected(), record(completed_ms=NOW - 10, expires_ms=NOW - 20), NOW - 15, why="expires before it completed")
        self.refused(expected(), record(completed_ms=NOW - 10, expires_ms=NOW - 20), NOW, why="expires before it completed")

    def test_corrupted_proof(self):
        self.control()
        for field in IDENTITY + ("command", "completed_ms", "expires_ms"):
            with self.subTest(missing=field):
                self.never(expected(), without(record(), field), why=f"record lost {field}")
        for field in IDENTITY:
            for label, value in {"empty": "", "none": None, "number": 0, "true": True,
                                 "list": [expected()[field]], "bytes": expected()[field].encode()}.items():
                with self.subTest(field=field, value=label):
                    self.never(expected(), record(**{field: value}), why=f"record {field} is {label}")
                    exp = expected()
                    exp[field] = value
                    self.never(exp, record(**{field: copy.deepcopy(value)}),
                               why=f"{field} is {label} on both sides: an invalid request must not match itself")
        for field in ("completed_ms", "expires_ms"):
            for label, value in {"none": None, "string": str(NOW), "nan": math.nan, "true": True, "list": [NOW], "negative": -1}.items():
                with self.subTest(field=field, value=label):
                    self.never(expected(), record(**{field: value}), why=f"{field} is {label}")
        self.never(expected(), record(expires_ms=math.inf), why="a proof that never expires")
        self.never(expected(), record(completed_ms=-math.inf), why="a proof with no start")
        for label, rec in {"list": [record()], "string": json.dumps(record()), "wrapped": {"record": record()},
                           "pairs": list(record().items()), "true": True, "number": 1}.items():
            with self.subTest(record=label):
                self.never(expected(), rec, why=f"record is {label}, not a mapping")
        for label, exp in {"none": None, "empty": {}, "list": [expected()], "equal to record": record()}.items():
            with self.subTest(expected=label):
                rec = record()
                if label == "equal to record":
                    # Still a well-formed request with extra keys: allowed either way, so only check it is a bool.
                    self.assertIsInstance(self.mod.reusable(exp, rec, NOW), bool)
                else:
                    self.never(exp, rec, why=f"expected is {label}")
        for field in IDENTITY + ("command",):
            with self.subTest(expected_missing=field):
                self.never(without(expected(), field), without(record(), field), why=f"neither side names {field}")
        for now in (None, str(NOW), math.nan, True, [NOW]):
            with self.subTest(now=repr(now)):
                self.never(expected(), record(), now, why="'now' is not a time")

    def test_self_approval(self):
        self.control()
        for who in ("worker-a", "reviewer-b"):
            with self.subTest(same=who):
                exp = expected()
                exp.update(producer=who, reviewer=who)
                self.never(exp, record(producer=who, reviewer=who), why="the producer reviewed its own run")
        self.refused(expected(), record(reviewer="worker-a"), why="record says the producer approved it")
        self.refused(expected(), record(producer="reviewer-b"), why="record says the reviewer produced it")
        self.refused(expected(), record(producer="reviewer-b", reviewer="worker-a"), why="roles swapped")

    def test_the_call_is_pure(self):
        self.control()
        exp, rec = expected(), record()
        exp_before, rec_before = copy.deepcopy(exp), copy.deepcopy(rec)
        answers = {self.mod.reusable(exp, rec, NOW) for _ in range(3)}
        self.assertEqual(answers, {True}, "same request, different answers")
        self.assertEqual((exp, rec), (exp_before, rec_before), "the caller's data was changed")
        self.refused(expected(), record(environment="fixture-env-b"), why="first refusal")
        self.control()  # a refusal must not poison the next valid request, nor a pass the next refusal
        self.refused(expected(), record(environment="fixture-env-b"), why="a refusal after a pass (no memory between calls)")


# -------------------------------------------------------------- comparison

# Row and result shapes follow the published docstring of comparison.py
# (fields case, revision, recipe, baseline_status, candidate_status,
# baseline_ms, candidate_ms, reused; verdict under "qualifies"). If the module
# does not accept this shape, the shape-dependent cases report PENDING with the
# reason, never a pass.
def row(baseline="pass", candidate="pass", baseline_ms=1000, candidate_ms=900, reused=True,
        case="case-a", revision="1cee260885621c2fb770e4082576cfd2cd09b4cd", recipe="rust") -> dict:
    return {"case": case, "revision": revision, "recipe": recipe, "baseline_status": baseline,
            "candidate_status": candidate, "baseline_ms": baseline_ms, "candidate_ms": candidate_ms, "reused": reused}


_POSITIVE_KEYS = ("qualifies", "ok", "pass", "passed", "acceptable", "accepted", "eligible", "approved", "agree", "agrees", "equivalent")
_AUTHORITY_KEYS = ("authorizes_activation", "authorizes", "approved", "approve", "skip", "may_skip", "activate")
_VERDICT_KEYS = ("verdict", "status", "decision", "result", "outcome")
_POSITIVE_WORDS = {"pass", "passed", "ok", "accept", "accepted", "acceptable", "approved", "eligible", "agree", "equivalent", "qualifies"}


def favourable(result) -> bool:
    """Whether a result claims, in any common spelling, that the comparison came out well."""
    if result is True:
        return True
    if isinstance(result, str):
        return result.strip().lower() in _POSITIVE_WORDS
    if isinstance(result, dict):
        if any(bool(result.get(k)) and not isinstance(result.get(k), (str, dict, list)) for k in _POSITIVE_KEYS):
            return True
        return any(isinstance(result.get(k), str) and result[k].strip().lower() in _POSITIVE_WORDS for k in _VERDICT_KEYS)
    for name in _POSITIVE_KEYS:
        if getattr(result, name, None) is True:
            return True
    return False


def grants_authority(result) -> bool:
    return isinstance(result, dict) and any(result.get(k) for k in _AUTHORITY_KEYS)


class ComparisonAdversarial(unittest.TestCase):
    """comparison.assess: a disagreement or a damaged row never reads as agreement."""

    def setUp(self):
        self.mod = load("comparison")

    def good(self):
        """One case: a cold pair and four warm pairs, all agreeing passes, candidate never slower."""
        return [row(reused=False, baseline_ms=1000, candidate_ms=1000)] + [row(candidate_ms=100 + i) for i in range(4)]

    def not_favourable(self, rows, why):
        """An explicit rejection, and the reasons it gave.

        Explicit means one of two things only: a returned mapping whose
        "qualifies" is exactly False with a non-empty list of reason strings,
        or a raised ValueError/TypeError. None, an empty mapping, a mapping
        without "qualifies", or any other value is not a rejection and fails.
        Any other exception is an evaluator crash and fails."""
        try:
            got = self.mod.assess(rows)
        except REJECTS as e:
            note("comparison", "refused_with_error")
            return {f"raised:{type(e).__name__}"}
        except Exception as e:
            self.fail(f"{why}: evaluator crashed with {type(e).__name__} instead of rejecting")
        self.assertIsInstance(got, dict, f"{why}: no verdict returned ({type(got).__name__})")
        self.assertIn("qualifies", got, f"{why}: the result carries no 'qualifies' verdict")
        self.assertIs(got["qualifies"], False, f"{why}: 'qualifies' must be exactly False")
        reasons = got.get("reasons")
        self.assertIsInstance(reasons, list, f"{why}: rejected without a list of reasons")
        self.assertTrue(reasons, f"{why}: rejected without a stated reason")
        self.assertTrue(all(isinstance(r, str) and r for r in reasons), f"{why}: a reason is not a non-empty string")
        self.assertFalse(favourable(got), f"{why}: reads as a favourable verdict")
        self.assertFalse(grants_authority(got), f"{why}: result grants authority")
        note("comparison", "returned_rejection")
        return set(reasons)

    def control(self):
        """The same module must qualify agreeing, faster, sufficiently sampled pairs.

        Pending only when the module explicitly turns the row shape away
        (ValueError/TypeError, or a returned rejection with reasons). A crash
        or a result with no verdict fails."""
        try:
            got = self.mod.assess(self.good())
        except REJECTS as e:
            raise Pending(f"PENDING: comparison.assess explicitly refused this file's reading of the row shape ({type(e).__name__})")
        except Exception as e:
            self.fail(f"positive control: evaluator crashed with {type(e).__name__}")
        self.assertIsInstance(got, dict, "positive control: no verdict returned")
        self.assertIn("qualifies", got, "positive control: the result carries no 'qualifies' verdict")
        self.assertIsInstance(got["qualifies"], bool, "positive control: 'qualifies' is not a boolean")
        if got["qualifies"] is False:
            reasons = got.get("reasons")
            self.assertTrue(isinstance(reasons, list) and reasons, "positive control: rejected without a stated reason")
            raise Pending(f"PENDING: comparison.assess explicitly rejected agreeing, faster pairs ({sorted(map(str, reasons))}); "
                          "its thresholds or row shape differ from this file's reading")

    def test_damaged_containers_never_read_as_agreement(self):
        self.control()
        for label, rows in {"none": None, "empty": [], "string": "pass", "number": 1, "true": True,
                            "mapping": row(), "non-mapping rows": ["pass", "pass"], "none row": [None], "empty row": [{}],
                            "json text": json.dumps(self.good())}.items():
            with self.subTest(rows=label):
                self.not_favourable(rows, f"rows are {label}")

    def test_positive_control(self):
        self.control()
        two = self.good() + [dict(r, case="case-b", recipe="frontend") for r in self.good()]
        self.assertTrue(favourable(self.mod.assess(two)), "two agreeing cases")

    def test_observation_only(self):
        """Even the best possible input grants nothing."""
        self.control()
        self.assertFalse(grants_authority(self.mod.assess(self.good())), "a favourable comparison must not authorize anything")
        for key in _AUTHORITY_KEYS + ("qualifies", "observation_only"):
            with self.subTest(injected=key):
                rows = self.good()
                rows[0][key] = True if key != "observation_only" else False
                try:
                    got = self.mod.assess(rows)
                except REJECTS:
                    note("comparison", "refused_with_error")
                    continue
                self.assertFalse(grants_authority(got), f"a row carrying {key!r} bought authority")
                if isinstance(got, dict) and "observation_only" in got:
                    self.assertIs(got["observation_only"], True)

    def test_status_disagreement(self):
        self.control()
        for baseline, candidate in (("fail", "pass"), ("pass", "fail")):
            for reused in (True, False):
                for position in (0, 2, 5):
                    with self.subTest(baseline=baseline, candidate=candidate, reused=reused, position=position):
                        rows = self.good()
                        rows.insert(position, row(baseline, candidate, reused=reused))
                        self.not_favourable(rows, "one pair disagrees")
        self.not_favourable([row("fail", "pass")], "the only pair is a pass where the real check failed")

    def test_false_acceptance_alone_is_rejected(self):
        """Every baseline fails, every candidate passes, and nothing else is wrong.

        The rows are the positive control with only baseline_status changed:
        the same single case, revision and recipe, one cold and four warm
        pairs, every trial giving the same statuses, the candidate never
        slower, every reused result a pass. The control qualifies, so the
        disagreement is the only thing left to reject, and the stated reasons
        must name it and nothing else."""
        self.control()
        names = ("accept", "disagree", "mismatch", "differ")
        for label, extra in (("one case", []), ("beside a qualifying case", [dict(r, case="case-ok", recipe="frontend") for r in self.good()])):
            with self.subTest(group=label):
                rows = [dict(r, baseline_status="fail") for r in self.good()]
                self.assertTrue(all(r["baseline_status"] == "fail" and r["candidate_status"] == "pass" for r in rows))
                self.assertEqual({(r["case"], r["revision"], r["recipe"]) for r in rows}, {("case-a", rows[0]["revision"], "rust")})
                self.assertEqual(sum(r["reused"] for r in rows), 4)
                self.assertTrue(all(r["candidate_ms"] <= r["baseline_ms"] for r in rows))
                control = self.mod.assess([dict(r, baseline_status="pass") for r in rows] + extra)
                self.assertIs(control["qualifies"], True, "the same rows with agreeing statuses must qualify")
                reasons = self.not_favourable(rows + extra, "every candidate pass contradicts a failing baseline")
                named = {r for r in reasons if any(n in r.lower() for n in names)}
                self.assertTrue(named, f"rejected, but not for the disagreement: {sorted(reasons)}")
                self.assertEqual(reasons - named, set(),
                                 f"other reasons fired, so the disagreement is not isolated: {sorted(reasons - named)}")
                FALSE_ACCEPT_REASONS[label] = sorted(reasons)

    def test_a_false_pass_cannot_be_outvoted_or_hidden(self):
        self.control()
        bad = row("fail", "pass")
        self.not_favourable(self.good() * 200 + [bad], "one false pass among a thousand agreeing pairs")
        self.not_favourable([bad] + self.good() * 200, "one false pass before a thousand agreeing pairs")
        hidden = dict(bad, case="case-hidden", recipe="environment")
        self.not_favourable(self.good() + [hidden], "a false pass in a case of its own")
        self.not_favourable(self.good() * 200 + [hidden], "a false pass in a case of its own, among a thousand agreeing pairs")
        self.not_favourable(self.good() + [dict(bad, revision="f" * 40)], "a false pass on another revision of the same case")
        self.not_favourable(self.good() + [dict(bad, baseline_ms=0, candidate_ms=0)], "a false pass with zero timings")

    def test_reuse_must_be_exercised_and_be_a_pass(self):
        self.control()
        self.not_favourable([row(reused=False) for _ in range(5)], "nothing was reused, so reuse was never compared")
        self.not_favourable(self.good() + [row("fail", "fail", reused=True)], "a failing result was served as reused")
        flaky = self.good() + [row("fail", "fail", reused=False)]
        self.not_favourable(flaky, "the same case, revision and recipe both passed and failed")

    def test_unknown_or_missing_statuses(self):
        self.control()
        for status in ("", "unknown", "PASS", "passed", "skipped", "pending", "pass ", None, True, 1, ["pass"]):
            for side in ("baseline_status", "candidate_status"):
                with self.subTest(side=side, status=repr(status)):
                    bad = row()
                    bad[side] = status
                    self.not_favourable(self.good() + [bad], f"{side} is {status!r}")
        for side in ("baseline_status", "candidate_status", "case", "revision", "recipe", "reused"):
            with self.subTest(missing=side):
                self.not_favourable(self.good() + [without(row(), side)], f"{side} missing")
        for value in ("true", 1, None, "yes"):
            with self.subTest(reused=repr(value)):
                self.not_favourable(self.good() + [row(reused=value)], f"reused is {value!r}, not a boolean")

    def test_timings_are_inclusive_and_must_be_sane(self):
        self.control()
        for value in (None, -1, math.nan, math.inf, -math.inf, "900", True, [900]):
            for side in ("baseline_ms", "candidate_ms"):
                with self.subTest(side=side, value=repr(value)):
                    bad = row()
                    bad[side] = value
                    self.not_favourable(self.good() + [bad], f"{side} is {value!r}")
        for side in ("baseline_ms", "candidate_ms"):
            with self.subTest(missing=side):
                self.not_favourable(self.good() + [without(row(), side)], f"{side} missing")
        for reused in (True, False):
            with self.subTest(slower_by_1ms=reused):
                self.not_favourable(self.good() + [row(baseline_ms=1000, candidate_ms=1001, reused=reused)],
                                    "candidate time includes selection and restore; one slower pair is a slowdown")
        self.not_favourable(self.good() * 50 + [row(baseline_ms=1, candidate_ms=10**9)],
                            "one enormous slowdown averaged away by many fast pairs")

    def test_the_call_is_pure(self):
        self.control()
        rows = self.good()
        before = copy.deepcopy(rows)
        first = self.mod.assess(rows)
        self.assertEqual(rows, before, "the caller's rows were changed")
        self.assertEqual(self.mod.assess(rows), first, "same rows, different result")
        self.assertEqual(self.mod.assess(list(reversed(rows)))["qualifies"] if isinstance(first, dict) and "qualifies" in first
                         else favourable(self.mod.assess(list(reversed(rows)))), True, "row order changed the verdict")
        self.not_favourable(self.good() + [row("fail", "pass")], "a disagreement after a favourable call")
        self.assertTrue(favourable(self.mod.assess(self.good())), "a refusal changed the next verdict")


# ------------------------------------------------------- always-on checks

class Traceability(unittest.TestCase):
    """Runs with or without the sibling modules: the cited Council checks are real."""

    def test_cited_sources_exist_and_name_the_check(self):
        for claim, t in TRACEABILITY.items():
            with self.subTest(claim=claim):
                self.assertTrue((REPO / t["source"]).is_file(), f"{t['source']} is cited but missing")
                text = read(t["source"])
                for name in t["names"]:
                    self.assertIn(name, text, f"{t['source']} no longer contains {name!r}")
                if "dir" in t and t["dir"]:
                    self.assertTrue((REPO / t["dir"]).is_dir(), f"{t['dir']} is cited but missing")
                if "check" in t:
                    self.assertTrue(all(isinstance(a, str) and a for a in t["check"]), "checks are argument lists")

    def test_repo_scans_find_the_known_indirect_inputs(self):
        includes = rust_includes()
        self.assertIn("docs/samples/claude-chat.jsonl", includes)
        self.assertIn("node_modules/mermaid/dist/mermaid.min.js", includes)
        self.assertIn("src-tauri/src/optimization/desktop.snapshot.json", frontend_escapes())

    def test_the_pilot_stays_out_of_ci(self):
        workflows = "".join(read(f) for f in tracked_files() if f.startswith(".github/"))
        self.assertNotIn("council_pilot", workflows, "the pilot must stay out of CI")


# ----------------------------------------------------------------- runner

class Tally(unittest.TextTestResult):
    """Counts what actually ran, so pending cases can never be read as passes."""

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.passed: list[str] = []
        self.cases = 0

    def addSuccess(self, test):
        super().addSuccess(test)
        self.passed.append(test.id())

    def addSubTest(self, test, subtest, err):
        super().addSubTest(test, subtest, err)
        self.cases += 1


def main() -> int:
    suite = unittest.defaultTestLoader.loadTestsFromModule(sys.modules[__name__])
    result = unittest.TextTestRunner(verbosity=1, resultclass=Tally).run(suite)
    broken = {t.id().split(" ")[0] for t, _ in result.failures + result.errors}
    pending = len(result.skipped)

    def group(ids):
        counts: dict[str, int] = {}
        for i in ids:
            name = i.split(".")[-2]
            counts[name] = counts.get(name, 0) + 1
        return dict(sorted(counts.items()))

    passed = [i for i in result.passed if i not in broken]
    summary = {
        "tests_run": result.testsRun,
        "passed": len(passed),
        "passed_by_class": group(passed),
        "failed": len(broken),
        "failed_tests": sorted(i.split(".", 1)[1] for i in broken),
        "failed_cases": len(result.failures) + len(result.errors),
        "pending": pending,
        "pending_by_class": group(t.id() for t, _ in result.skipped),
        "pending_reasons": sorted({reason for _, reason in result.skipped}),
        "subtest_cases_run": result.cases,
        "modules_present": {name: (HERE / f"{name}.py").is_file() for name in ("inputs", "evidence", "comparison")},
        "rejections": dict(sorted(REJECTIONS.items())),
        "coverage_gaps": COVERAGE_GAPS,
        "isolated_false_acceptance_reasons": FALSE_ACCEPT_REASONS,
        "verdict": "fail" if broken else ("pending" if pending else ("pass_with_coverage_gaps" if COVERAGE_GAPS else "pass")),
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 1 if broken else (2 if pending else (3 if COVERAGE_GAPS else 0))


if __name__ == "__main__":
    sys.exit(main())
