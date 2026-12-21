#!/usr/bin/env python3
"""Council-first shadow experiment: forced fresh reference checks against a
candidate that may select and reuse, on identical clean pinned source.

Opt-in and observation-only. Nothing here approves, skips or gates anything.
See README.md next to this file for the rules and the coverage boundaries.
"""
from __future__ import annotations

import argparse
import copy
import hashlib
import importlib.util
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
SCHEMA = "council-pilot-report-v1"
POLICY_VERSION = "council-pilot-policy-v1"
ROW_KEYS = ("case", "revision", "recipe", "baseline_status", "candidate_status",
            "baseline_ms", "candidate_ms", "reused")
FACT_KEYS = ("recipe", "revision", "tree", "toolchain", "environment", "command",
             "policy", "producer", "reviewer", "run_id")
COMPONENTS = (("inputs", "affected"), ("evidence", "reusable"), ("comparison", "assess"))
CASES = ("cold", "repeat", "unrelated_change", "relevant", "dirty", "expired", "fail")
SIMULATED = ("SIMULATED producer placeholder (not an identity)",
             "SIMULATED reviewer placeholder (not an identity)")
LANES = ("baseline", "candidate")

# The checks. `needs` names things that must already be present; nothing is ever installed.
RECIPES = {
    "rust": {
        "dir": "src-tauri", "argv": ["cargo", "test", "--lib"], "timeout_s": 2700,
        "tools": {"cargo": ["cargo", "-V"], "rustc": ["rustc", "-vV"]},
        "preflight": ["cargo", "metadata", "--offline", "--format-version", "1"],
        "preflight_missing": "cargo_dependencies", "needs": [],
    },
    "frontend": {
        "dir": "", "argv": ["npm", "test"], "timeout_s": 900,
        "tools": {"node": ["node", "--version"], "npm": ["npm", "--version"]},
        "needs": ["node_modules"],
    },
    "types": {
        "dir": "", "argv": ["npm", "run", "check"], "timeout_s": 900,
        "tools": {"node": ["node", "--version"], "npm": ["npm", "--version"]},
        "needs": ["node_modules"],
    },
    "environment": {
        "dir": "", "timeout_s": 900,
        "argv": ["python3", "-EsB", "-m", "unittest", "discover", "-s",
                 "scripts/verification/environment", "-p", "test_*.py"],
        "tools": {"python3": ["python3", "--version"]}, "needs": [],
    },
}

# Deliberate failures, committed only inside the disposable workspaces.
FAILURES = {
    "rust": ("src-tauri/src/lib.rs", "append",
             "\n#[cfg(test)]\nmod council_pilot_probe {\n    #[test]\n    fn deliberate_failure() {\n"
             "        panic!(\"council pilot deliberate failure\");\n    }\n}\n"),
    "frontend": ("src/lib/councilPilotProbe.test.ts", "create",
                 "import { expect, test } from \"vitest\";\n\n"
                 "test(\"council pilot deliberate failure\", () => {\n  expect(1).toBe(2);\n});\n"),
    "types": ("src/lib/councilPilotProbe.ts", "create",
              "export const councilPilotProbe: number = \"deliberate type failure\";\n"),
    "environment": ("scripts/verification/environment/test_council_pilot_probe.py", "create",
                    "import unittest\n\n\nclass Probe(unittest.TestCase):\n"
                    "    def test_deliberate_failure(self):\n"
                    "        self.fail(\"council pilot deliberate failure\")\n"),
}
UNRELATED = ("docs/council-pilot-probe.md", "create", "Disposable council pilot probe.\n")

# Harmless changes to a recipe's own inputs: the candidate must run that recipe again.
RELEVANT = {
    "rust": ("src-tauri/src/lib.rs", "append", "\n// council pilot harmless probe\n"),
    "frontend": ("src/lib/councilPilotHarmless.test.ts", "create",
                 "import { expect, test } from \"vitest\";\n\n"
                 "test(\"council pilot harmless probe\", () => {\n  expect(1).toBe(1);\n});\n"),
    "types": ("src/lib/councilPilotHarmless.ts", "create", "export const councilPilotHarmless: number = 1;\n"),
    "environment": ("scripts/verification/environment/README.md", "append", "\nCouncil pilot harmless probe.\n"),
}

FIXED_ENV = {"CARGO_NET_OFFLINE": "true", "npm_config_offline": "true",
             "npm_config_update_notifier": "false", "npm_config_fund": "false",
             "NO_COLOR": "1", "LANG": "C.UTF-8"}
PASSED_ENV = ("PATH", "HOME", "TMPDIR", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN")
FIXTURE_DATE = "2000-01-01T00:00:00+0000"

LIMITATIONS = [
    "Observation only: no result here approves, skips or gates anything, and CI is unchanged.",
    "Covers only the listed recipes on the machine that ran them: no Tauri build, bundle, release, "
    "installer, updater, clippy, fmt, ignored real-CLI tests, GUI or cross-platform checks.",
    "Nothing is installed or downloaded; a recipe whose runtime or dependencies are absent is "
    "reported unknown (incomplete), never pass.",
    "Producer and reviewer are operator-supplied facts the harness cannot authenticate; without two "
    "distinct ones no result is ever reused.",
    "Evidence lives in memory for one run id and one trial; it is never read from or written to the "
    "tested repository.",
    "Each row's candidate_ms carries the whole shared selection cost (clean check, diff, affected), "
    "so sums over rows overstate candidate time. Workspace checkout is excluded from row times; "
    "the pairs list has whole-lane and whole-pair wall times with checkout and every overhead.",
    "A lane's wall time includes the harness's own tree checks, and for the baseline the making of "
    "records, which a plain full run would not pay.",
    "Baseline and candidate run in separate clones with separate Cargo target folders, one after "
    "the other, alternating who goes first (the reference always goes first in the expired case); "
    "the operating system's file cache is shared.",
    "When nothing changed since the pinned commit the driver treats no recipe as affected without "
    "asking inputs.affected, which answers every recipe for an empty list. Reuse then rests on "
    "the identical revision and tree plus the evidence check.",
    "comparison.assess requires warm pairs in every case, so cases that must run everything "
    "(cold, dirty, expired, deliberate failures) keep a run from qualifying by its rules.",
    "Toolchain identity is version output only, plus the installed package lock for npm recipes; "
    "binaries, system libraries and global Cargo caches are not hashed.",
    "Timings are single wall-clock samples on a shared machine.",
]


class SetupError(Exception):
    pass


class Uncertain(Exception):
    pass


def digest(value) -> str:
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for block in iter(lambda: fh.read(1 << 16), b""):
            h.update(block)
    return h.hexdigest()


def identities_ok(producer, reviewer) -> bool:
    names = [x.strip().casefold() if isinstance(x, str) else "" for x in (producer, reviewer)]
    return all(n and n != "unknown" for n in names) and names[0] != names[1]


def own_check(expected: dict, record, now_ms: int) -> bool:
    """The driver's own reuse test. A sibling's yes never overrides a no here."""
    if not isinstance(record, dict) or record.get("status") != "pass":
        return False
    if any(expected.get(k) is None or record.get(k) != expected[k] for k in FACT_KEYS):
        return False
    done, ends = record.get("completed_ms"), record.get("expires_ms")
    return type(done) is int and type(ends) is int and done <= now_ms < ends


def load_components(directory: Path):
    """Loads the sibling modules from the harness folder (never from the tested source)."""
    found, problems, hashes = {}, [], {}
    sys.path.insert(0, str(directory))
    try:
        for name, attr in COMPONENTS:
            path = directory / f"{name}.py"
            hashes[name] = None
            try:
                hashes[name] = sha256_file(path)
                spec = importlib.util.spec_from_file_location(f"council_pilot_{name}", path)
                module = importlib.util.module_from_spec(spec)
                spec.loader.exec_module(module)
                fn = getattr(module, attr)
                if not callable(fn):
                    raise TypeError(attr)
                found[name] = fn
            except Exception:
                problems.append(f"missing_component:{name}")
    finally:
        sys.path.remove(str(directory))
    return found, problems, hashes


class TrustedStore:
    """Records the harness made itself in this run. Nothing else can get in."""

    def __init__(self):
        self._items = {}

    def put(self, record: dict):
        self._items[record["recipe"]] = (copy.deepcopy(record), digest(record))

    def get(self, recipe: str):
        item = self._items.get(recipe)
        if item is None:
            return None
        record, seal = copy.deepcopy(item[0]), item[1]
        return record if digest(record) == seal else None


class Pilot:
    def __init__(self, repo, revision, work, *, recipes=None, table=None, failures=None,
                 unrelated=UNRELATED, modules_dir=HERE, producer=None, reviewer=None,
                 node_modules=None, ttl_ms=3_600_000, trials=1, repeats=2, cases=CASES,
                 clock=None, source_label="unspecified", relevant=None, simulate_identities=False):
        self.repo, self.work = Path(repo).resolve(), Path(work).resolve()
        self.revision_arg = revision
        self.table = copy.deepcopy(table if table is not None else RECIPES)
        self.failures = FAILURES if failures is None else failures
        self.unrelated = unrelated
        self.recipes = list(recipes) if recipes else list(self.table)
        self.modules_dir = Path(modules_dir)
        self.relevant = RELEVANT if relevant is None else relevant
        self.simulated = bool(simulate_identities)
        if self.simulated and (producer is not None or reviewer is not None):
            raise SetupError("a simulation takes no producer or reviewer")
        self.producer, self.reviewer = SIMULATED if self.simulated else (producer, reviewer)
        self.identity_basis = ("simulated" if self.simulated else
                               "operator_supplied_unauthenticated" if identities_ok(producer, reviewer)
                               else "none")
        self.pairs, self.started = [], time.perf_counter_ns()
        self.node_modules = Path(node_modules).resolve() if node_modules else None
        self.ttl_ms, self.trials, self.repeats = ttl_ms, trials, repeats
        self.cases = tuple(cases)
        self.now_ms = clock or (lambda: time.time_ns() // 1_000_000)
        self.source_label = source_label
        self.run_id = os.urandom(16).hex()
        self.rows, self.details, self.fixtures, self.log_n = [], [], {}, 0
        passed = {k: os.environ[k] for k in PASSED_ENV if k in os.environ}
        self.env = {**passed, **FIXED_ENV}
        self.git_env = {**{k: v for k, v in passed.items() if k in ("PATH", "HOME")},
                        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
                        "GIT_TERMINAL_PROMPT": "0", "LANG": "C",
                        "GIT_AUTHOR_NAME": "council pilot fixture",
                        "GIT_AUTHOR_EMAIL": "council-pilot-fixture@invalid",
                        "GIT_COMMITTER_NAME": "council pilot fixture",
                        "GIT_COMMITTER_EMAIL": "council-pilot-fixture@invalid",
                        "GIT_AUTHOR_DATE": FIXTURE_DATE, "GIT_COMMITTER_DATE": FIXTURE_DATE}
        self.environment = digest({"platform": sys.platform, "machine": platform.machine(),
                                   "libc": list(platform.libc_ver()), "fixed": FIXED_ENV,
                                   "passed": sorted(passed)})

    # ---- plumbing -------------------------------------------------------

    def ws(self, lane: str) -> Path:
        return self.work / "ws" / lane

    def git(self, lane: str, *args: str, env=None) -> str:
        done = subprocess.run(["git", "-C", str(self.ws(lane)), *args], env=env or self.git_env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True)
        if done.returncode != 0:
            raise Uncertain(f"git_{args[0]}")
        return done.stdout.strip()

    def tree_of(self, lane: str) -> str:
        """Git tree id of the workspace as it is on disk (tracked, changed and untracked files)."""
        index = self.work / "index" / lane
        index.unlink(missing_ok=True)
        env = {**self.git_env, "GIT_INDEX_FILE": str(index)}
        self.git(lane, "read-tree", "HEAD", env=env)
        self.git(lane, "add", "-A", env=env)
        return self.git(lane, "write-tree", env=env)

    def policy(self, ttl_ms: int) -> str:
        return digest({"version": POLICY_VERSION, "recipes": self.table, "ttl_ms": ttl_ms,
                       "fixed_env": FIXED_ENV})

    def probe(self, recipe: str, lane: str, cache: dict):
        """Toolchain identity from what is installed now; None when it can't be established."""
        parts = []
        for tool, argv in sorted(self.table[recipe]["tools"].items()):
            key = tuple(argv)
            if key not in cache:
                cache[key] = None
                if shutil.which(argv[0], path=self.env.get("PATH")):
                    try:
                        done = subprocess.run(argv, env=self.env, stdin=subprocess.DEVNULL,
                                              capture_output=True, text=True, timeout=60)
                        if done.returncode == 0 and (done.stdout or done.stderr).strip():
                            cache[key] = (done.stdout or done.stderr).strip()
                    except (OSError, subprocess.SubprocessError):
                        pass
            if cache[key] is None:
                return None
            parts.append([tool, cache[key]])
        if "node_modules" in self.table[recipe]["needs"]:
            lock = self.ws(lane) / "node_modules" / ".package-lock.json"
            if not lock.is_file():
                return None
            parts.append(["node_modules", sha256_file(lock)])
        return digest(parts)

    def facts(self, recipe: str, lane: str, revision: str, ttl_ms: int, cache: dict) -> dict:
        return {"recipe": recipe, "revision": revision,
                "tree": self.git(lane, "rev-parse", "--verify", f"{revision}^{{tree}}"),
                "toolchain": self.probe(recipe, lane, cache), "environment": self.environment,
                "command": list(self.table[recipe]["argv"]), "policy": self.policy(ttl_ms),
                "producer": self.producer, "reviewer": self.reviewer, "run_id": self.run_id}

    # ---- setup ----------------------------------------------------------

    def setup(self):
        def source(*args):
            done = subprocess.run(["git", "-C", str(self.repo), *args], stdin=subprocess.DEVNULL,
                                  capture_output=True, text=True)
            if done.returncode != 0:
                raise SetupError(f"source repository: git {args[0]} failed")
            return done.stdout.strip()

        top = Path(source("rev-parse", "--show-toplevel")).resolve()
        if self.work == top or top in self.work.parents:
            raise SetupError("the work folder must be outside the tested repository")
        self.base = source("rev-parse", "--verify", f"{self.revision_arg}^{{commit}}")
        unknown = [r for r in self.recipes if r not in self.table]
        if unknown:
            raise SetupError(f"unknown recipe: {unknown[0]}")
        if self.node_modules is None and (top / "node_modules").is_dir():
            self.node_modules = top / "node_modules"
        for sub in ("ws", "index", "logs", "target"):
            (self.work / sub).mkdir(parents=True, exist_ok=True)
        for lane in LANES:
            done = subprocess.run(["git", "clone", "--quiet", "--no-checkout", "--no-tags",
                                   str(top), str(self.ws(lane))], stdin=subprocess.DEVNULL,
                                  capture_output=True, text=True)
            if done.returncode != 0:
                raise SetupError("could not clone the source repository")
            try:
                self.git(lane, "cat-file", "-e", f"{self.base}^{{commit}}")
            except Uncertain:
                try:
                    self.git(lane, "fetch", "--quiet", "--no-tags", str(top), self.base)
                except Uncertain:
                    raise SetupError("the pinned revision is not available to the workspace")
            with open(self.ws(lane) / ".git" / "info" / "exclude", "a") as fh:
                fh.write("/node_modules\n")
        self.base_tree = self.git("baseline", "rev-parse", f"{self.base}^{{tree}}")
        self.components, self.problems, self.component_hashes = load_components(self.modules_dir)

    def fixture(self, name: str, spec) -> str:
        """A disposable commit on top of the pinned revision, made once and shared by both lanes."""
        if name not in self.fixtures:
            path, kind, text = spec
            self.checkout("baseline", self.base)
            target = self.ws("baseline") / path
            if kind == "create":
                if target.exists():
                    raise Uncertain("fixture_exists")
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(text)
            else:
                if not target.is_file():
                    raise Uncertain("fixture_target_missing")
                with open(target, "a") as fh:
                    fh.write(text)
            self.git("baseline", "add", "-A")
            self.git("baseline", "commit", "--quiet", "--no-verify", "--no-gpg-sign",
                     "-m", f"council pilot disposable fixture: {name}")
            self.git("baseline", "branch", "-f", f"pilot-{name}", "HEAD")
            self.git("candidate", "fetch", "--quiet", "--no-tags", str(self.ws("baseline")),
                     f"pilot-{name}")
            self.fixtures[name] = self.git("baseline", "rev-parse", "HEAD")
        return self.fixtures[name]

    def checkout(self, lane: str, revision: str):
        self.git(lane, "checkout", "--quiet", "--detach", "--force", revision)
        self.git(lane, "reset", "--quiet", "--hard", revision)
        self.git(lane, "clean", "--quiet", "-fdx")
        if self.node_modules is not None:
            link = self.ws(lane) / "node_modules"
            if not link.exists():
                link.symlink_to(self.node_modules, target_is_directory=True)

    # ---- running one check ---------------------------------------------

    def fresh(self, lane: str, recipe: str) -> dict:
        """Runs the recipe now. pass / fail from the exit code; anything unclear is unknown."""
        spec, start = self.table[recipe], time.perf_counter_ns()
        out = {"status": "unknown", "exit_code": None, "reason": None, "log_sha256": None,
               "log_bytes": None, "tests_ran": None}

        def finish(reason=None):
            out["reason"] = reason
            out["ms"] = round((time.perf_counter_ns() - start) / 1e6)
            return out

        cwd = self.ws(lane) / spec["dir"]
        env = {**self.env, "CARGO_TARGET_DIR": str(self.work / "target" / lane)}
        for argv in list(spec["tools"].values()) + [spec["argv"]]:
            if not shutil.which(argv[0], path=env.get("PATH")):
                return finish(f"missing_runtime:{argv[0]}")
        for need in spec["needs"]:
            if not (self.ws(lane) / need).exists():
                return finish(f"missing_runtime:{need}")
        if not cwd.is_dir():
            return finish("missing_folder")
        self.log_n += 1
        log = self.work / "logs" / f"{self.log_n:04d}-{lane}-{recipe}.log"
        if spec.get("preflight"):
            code, problem = self.execute(spec["preflight"], cwd, env, 300, subprocess.DEVNULL)
            if problem or code != 0:
                return finish(problem or f"missing_runtime:{spec['preflight_missing']}")
        with open(log, "wb") as fh:
            code, problem = self.execute(spec["argv"], cwd, env, spec["timeout_s"], fh)
        out["log_sha256"], out["log_bytes"] = sha256_file(log), log.stat().st_size
        if problem:
            return finish(problem)
        out["exit_code"], out["status"] = code, "pass" if code == 0 else "fail"
        out["tests_ran"] = count_tests(log)
        return finish()

    @staticmethod
    def execute(argv, cwd, env, timeout_s, stdout):
        try:
            proc = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=stdout,
                                    stderr=subprocess.STDOUT, start_new_session=True)
        except OSError:
            return None, "launch_error"
        expired = threading.Event()

        def stop():
            expired.set()
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

        timer = threading.Timer(timeout_s, stop)  # a plain wait() keeps the timing exact
        timer.start()
        try:
            code = proc.wait()
        finally:
            timer.cancel()
        return (None, "timeout") if expired.is_set() else (code, None)

    # ---- the two lanes --------------------------------------------------

    def baseline(self, tree: str, recordable: bool, ttl_ms: int, made: TrustedStore) -> dict:
        """Forced fresh run of every recipe. Clean passing runs at the pinned revision become records."""
        results = {}
        for recipe in self.recipes:
            result = results[recipe] = self.fresh("baseline", recipe)
            try:
                result["tree_changed"] = self.tree_of("baseline") != tree
                if recordable and result["status"] == "pass" and not result["tree_changed"]:
                    head = self.git("baseline", "rev-parse", "HEAD")
                    done = self.now_ms()
                    made.put({**self.facts(recipe, "baseline", head, ttl_ms, {}), "status": "pass",
                              "completed_ms": done, "expires_ms": done + ttl_ms})
            except Uncertain as problem:
                result["status"], result["reason"] = "unknown", f"uncertain:{problem}"
        return results

    def candidate(self, tree: str, dirty: bool, ttl_ms: int, view: TrustedStore) -> dict:
        """Selects, reuses what every rule allows and runs the rest. Any doubt runs everything."""
        start = time.perf_counter_ns()
        forced, affected, paths = list(self.problems), None, None
        if not identities_ok(self.producer, self.reviewer):
            forced.append("no_independent_identities")
        basis = None
        if forced:
            # Reuse is already impossible, so every recipe runs whatever selection would say.
            # Skip the clean check, diff, selector and evidence work; nothing about running changes.
            basis = "skipped_upfront"
            if dirty:
                forced.append("dirty_tree")
        else:
            try:
                head = self.git("candidate", "rev-parse", "HEAD")
                if dirty or self.tree_of("candidate") != self.git("candidate", "rev-parse", "HEAD^{tree}"):
                    forced.append("dirty_tree")
                listed = self.git("candidate", "diff", "--name-only", "-z", self.base, head)
                paths = [p for p in listed.split("\0") if p]
            except Uncertain as problem:
                forced.append(f"uncertain:{problem}")
        if forced:
            pass
        elif not paths:
            if head == self.base:  # the pinned commit itself, clean: there is no change to select on
                affected, basis = set(), "identical_tree"
            else:
                forced.append("uncertain:empty_diff")
        else:
            try:
                answer = self.components["inputs"](list(paths))
                if type(answer) not in (set, frozenset) or not all(
                        isinstance(x, str) and x in self.table for x in answer):
                    raise ValueError
                affected, basis = set(answer), "inputs"
            except Exception:
                forced.append("uncertain:affected")
        shared_ms = (time.perf_counter_ns() - start) / 1e6

        own_ms, restore, cache = {r: 0.0 for r in self.recipes}, {}, {}
        if not forced:
            for recipe in (r for r in self.recipes if r not in affected):
                began = time.perf_counter_ns()
                try:
                    record = view.get(recipe)
                    if record is None:  # nothing to check against: no probe or proof work
                        forced.append(f"no_trusted_evidence:{recipe}")
                        own_ms[recipe] = (time.perf_counter_ns() - began) / 1e6
                        continue
                    expected = self.facts(recipe, "candidate", self.base, ttl_ms, cache)
                    now = self.now_ms()
                    if self.components["evidence"](copy.deepcopy(expected), copy.deepcopy(record), now) is not True:
                        forced.append(f"not_reusable:{recipe}")
                    elif not own_check(expected, record, now):
                        forced.append(f"evidence_disagreement:{recipe}")
                    else:
                        restore[recipe] = record
                except Exception:
                    forced.append(f"uncertain:evidence:{recipe}")
                own_ms[recipe] = (time.perf_counter_ns() - began) / 1e6
        if forced:
            restore = {}

        results = {}
        for recipe in [r for r in self.recipes if r not in restore]:
            results[recipe] = self.fresh("candidate", recipe)
            if results[recipe]["status"] != "pass" and restore:
                forced.append("failure_forces_all")
                for late in restore:
                    results[late] = self.fresh("candidate", late)
                restore = {}
        for recipe, record in restore.items():
            began = time.perf_counter_ns()
            ok = view.get(recipe) == record and own_check(
                self.facts(recipe, "candidate", self.base, ttl_ms, cache), record, self.now_ms())
            results[recipe] = {"status": "pass" if ok else "unknown", "exit_code": None,
                               "reason": None if ok else "uncertain:restore", "log_sha256": None,
                               "log_bytes": None, "tests_ran": None, "reused": ok,
                               "ms": round((time.perf_counter_ns() - began) / 1e6)}
        try:
            changed = self.tree_of("candidate") != tree
        except Uncertain:
            changed = True
        for recipe, result in results.items():
            result.setdefault("reused", False)
            result["tree_changed"] = changed
            result["selection_ms"] = round(shared_ms + own_ms[recipe])
            result["ms"] += result["selection_ms"]
        return {"results": results, "forced": sorted(set(forced)),
                "affected": sorted(affected) if affected is not None else None, "selection_basis": basis,
                "changed_paths": len(paths) if paths is not None else None}

    # ---- cases ----------------------------------------------------------

    def plan(self):
        out = []
        if "cold" in self.cases:
            out.append(("cold", None))
        if "repeat" in self.cases:
            out += [("repeat", None)] * self.repeats
        if "unrelated_change" in self.cases:
            out.append(("unrelated_change", None))
        if "relevant" in self.cases:
            out += [(f"relevant_{r}", None) for r in self.recipes if r in self.relevant]
        for name in ("dirty", "expired"):
            if name in self.cases:
                out.append((name, None))
        if "fail" in self.cases:
            out += [(f"fail_{r}", r) for r in self.recipes if r in self.failures]
        return out

    def pair(self, trial: int, case: str, target, store: TrustedStore, number: int):
        dirty, ttl_ms, head = case == "dirty", self.ttl_ms, self.base
        made = TrustedStore()
        view = made if case == "expired" else store
        if case == "expired":
            ttl_ms = 0
        order = LANES if (case == "expired" or (number + trial) % 2 == 1) else LANES[::-1]
        # comparison.assess groups trials by case: the cold and repeated runs of the unchanged
        # pinned commit are one case, told apart by "phase".
        label = "unchanged" if case in ("cold", "repeat") else case
        info = {"pair": len(self.pairs), "trial": trial, "case": label, "phase": case,
                "first_lane": order[0], "dirty": dirty, "deliberate_failure": target}
        timing = {"pair": len(self.pairs), "trial": trial, "case": label, "phase": case, "first_lane": order[0],
                  "prepare_ms": None, "baseline_lane_ms": None, "candidate_lane_ms": None}
        self.pairs.append(timing)
        began = mark = time.perf_counter_ns()

        def lap(key):
            nonlocal mark
            now = time.perf_counter_ns()
            timing[key], mark = round((now - mark) / 1e6), now
            timing["pair_wall_ms"] = round((now - began) / 1e6)

        try:
            if case == "unrelated_change":
                head = self.fixture(case, self.unrelated)
            elif case.startswith("relevant_"):
                head = self.fixture(case, self.relevant[case[len("relevant_"):]])
            elif target:
                head = self.fixture(case, self.failures[target])
            trees = set()
            for lane in LANES:
                self.checkout(lane, head)
                if dirty:
                    probe = self.ws(lane) / self.unrelated[0]
                    probe.parent.mkdir(parents=True, exist_ok=True)
                    probe.write_text(self.unrelated[2])
                if self.git(lane, "rev-parse", "HEAD") != head:
                    raise Uncertain("head")
                trees.add(self.tree_of(lane))
            if len(trees) != 1 or (not dirty and trees != {self.git("baseline", "rev-parse", "HEAD^{tree}")}):
                raise Uncertain("source_mismatch")
            tree = trees.pop()
            lap("prepare_ms")
            for lane in order:
                if lane == "baseline":
                    base = self.baseline(tree, head == self.base and not dirty, ttl_ms, made)
                else:
                    cand = self.candidate(tree, dirty, ttl_ms, view)
                lap(f"{lane}_lane_ms")
        except Uncertain as problem:
            lap("failed_after_ms")
            for recipe in self.recipes:
                self.emit(label, head, recipe, None, None, {**info, "reason": f"uncertain:{problem}"})
            return
        if case in ("cold", "repeat"):
            for recipe in self.recipes:
                record = made.get(recipe)
                if record is not None:
                    store.put(record)
        for recipe in self.recipes:
            self.emit(label, head, recipe, base[recipe], cand["results"][recipe],
                      {**info, "tree": tree, "forced": cand["forced"], "affected": cand["affected"],
                       "selection_basis": cand["selection_basis"],
                       "changed_paths": cand["changed_paths"]})

    def emit(self, case, head, recipe, base, cand, info):
        keep = ("exit_code", "reason", "log_sha256", "log_bytes", "tests_ran", "tree_changed")
        self.rows.append({
            "case": case, "revision": head, "recipe": recipe,
            "baseline_status": base["status"] if base else "unknown",
            "candidate_status": cand["status"] if cand else "unknown",
            "baseline_ms": base["ms"] if base else 0, "candidate_ms": cand["ms"] if cand else 0,
            "reused": bool(cand and cand["reused"])})
        self.details.append({**info, "recipe": recipe,
                             "baseline": {k: base.get(k) for k in keep} if base else None,
                             "candidate": {**{k: cand.get(k) for k in keep},
                                           "selection_ms": cand["selection_ms"]} if cand else None})

    # ---- the experiment -------------------------------------------------

    def run(self) -> dict:
        self.setup()
        self.setup_ms = round((time.perf_counter_ns() - self.started) / 1e6)
        for trial in range(1, self.trials + 1):
            store = TrustedStore()  # every trial starts with no evidence
            shutil.rmtree(self.work / "target", ignore_errors=True)
            (self.work / "target").mkdir()
            for number, (case, target) in enumerate(self.plan()):
                self.pair(trial, case, target, store, number)
        return self.report()

    def report(self) -> dict:
        rows, cache = self.rows, {}
        recipes = {}
        for recipe in self.recipes:
            spec = self.table[recipe]
            self.probe(recipe, "baseline", cache)
            recipes[recipe] = {"dir": spec["dir"], "command": spec["argv"],
                               "preflight": spec.get("preflight"), "needs": spec["needs"],
                               "tools": {t: cache[tuple(a)].splitlines()[0] if cache.get(tuple(a)) else None
                                         for t, a in spec["tools"].items()}}
        if "comparison" in self.components:
            try:
                assessment = self.components["comparison"](copy.deepcopy(rows))
                if not isinstance(assessment, dict):
                    raise TypeError
                json.dumps(assessment)
            except Exception:
                assessment = {"status": "incomplete", "reason": "comparison_error"}
        else:
            assessment = {"status": "incomplete", "reason": "missing_component:comparison"}

        def count(key):
            return {s: sum(r[key] == s for r in rows) for s in ("pass", "fail", "unknown")}

        unknown = sum("unknown" in (r["baseline_status"], r["candidate_status"]) for r in rows)
        mismatches = [i for i, r in enumerate(rows) if r["baseline_status"] != r["candidate_status"]]
        failures = [{"case": d["case"], "recipe": d["recipe"],
                     "baseline_detected": r["baseline_status"] == "fail",
                     "candidate_detected": r["candidate_status"] == "fail"}
                    for r, d in zip(rows, self.details) if d["deliberate_failure"] == d["recipe"]]
        incomplete = set(self.problems)
        for d in self.details:
            for side in ("baseline", "candidate"):
                reason = (d.get(side) or {}).get("reason") or d.get("reason")
                if reason:
                    incomplete.add(reason)
        if unknown:
            incomplete.add("unknown_rows")
        if assessment.get("status") == "incomplete":
            incomplete.add(assessment.get("reason") or "assessment")
        if any(not f["baseline_detected"] for f in failures):
            incomplete.add("deliberate_failure_not_detected_by_reference")
        notes = []
        if self.simulated:
            notes.append("SIMULATION: placeholder identities stood in for a real producer and reviewer; "
                         "these results are excluded from qualification")
        elif self.identity_basis == "none":
            notes.append("no two distinct producer and reviewer identities were supplied, so reuse was never allowed")
        full = set(self.recipes) == set(RECIPES) and set(self.cases) == set(CASES)
        blocked = []
        if self.simulated:
            blocked.append("simulated_identities")
        if self.identity_basis == "none":
            blocked.append("no_independent_identities")
        if not full:
            blocked.append("limited_scope")
        if incomplete:
            blocked.append("incomplete")
        qualification = {"authorizes_activation": False, "eligible": not blocked, "blocked_by": blocked,
                         "qualifies": not blocked and assessment.get("qualifies") is True}
        pairs = self.pairs

        def total(key):
            return sum(p.get(key) or 0 for p in pairs)

        timing = {
            "process_wall_ms": round((time.perf_counter_ns() - self.started) / 1e6),
            "setup_ms": self.setup_ms, "pairs": len(pairs), "pair_wall_ms": total("pair_wall_ms"),
            "prepare_ms": total("prepare_ms"), "baseline_lane_ms": total("baseline_lane_ms"),
            "candidate_lane_ms": total("candidate_lane_ms"),
            "first_lane": {lane: sum(p["first_lane"] == lane for p in pairs) for lane in LANES},
            "unfavorable": {
                "rows_candidate_slower": [i for i, r in enumerate(rows) if r["candidate_ms"] > r["baseline_ms"]],
                "pairs_candidate_lane_slower": [p["pair"] for p in pairs if p["baseline_lane_ms"] is not None
                                                and p["candidate_lane_ms"] is not None
                                                and p["candidate_lane_ms"] > p["baseline_lane_ms"]]}}
        if not any(r["reused"] for r in rows):
            notes.append("no result was reused in this run")
        summary = {
            "complete": not incomplete, "incomplete_reasons": sorted(incomplete), "rows": len(rows),
            "baseline": count("baseline_status"), "candidate": count("candidate_status"),
            "unknown_rows": unknown, "mismatched_rows": mismatches,
            "reused_rows": sum(r["reused"] for r in rows), "deliberate_failures": failures,
            "baseline_ms": sum(r["baseline_ms"] for r in rows),
            "candidate_ms": sum(r["candidate_ms"] for r in rows), "notes": notes, "timing": timing}
        report = {
            "schema": SCHEMA, "observation_only": True, "simulation": self.simulated,
            "identity_basis": self.identity_basis, "qualification": qualification,
            "scope": {"full": full, "recipes": self.recipes, "all_recipes": sorted(RECIPES)},
            "pairs": pairs, "run_id": self.run_id,
            "source": {"label": self.source_label, "revision": self.base, "tree": self.base_tree},
            "harness": {"run_py_sha256": sha256_file(Path(__file__).resolve()),
                        "components_sha256": self.component_hashes, "policy": self.policy(self.ttl_ms),
                        "environment": self.environment},
            "parameters": {"recipes": self.recipes, "cases": list(self.cases), "trials": self.trials,
                           "repeats": self.repeats, "ttl_ms": self.ttl_ms,
                           "producer_supplied": not self.simulated and isinstance(self.producer, str),
                           "reviewer_supplied": not self.simulated and isinstance(self.reviewer, str),
                           "node_modules_supplied": self.node_modules is not None},
            "recipes": recipes, "rows": rows, "details": self.details, "summary": summary,
            "assessment": assessment, "limitations": LIMITATIONS}
        return scrub(report, [self.work, self.repo, Path.home(), self.node_modules])


def count_tests(log: Path):
    """Best effort: tests run, from unittest or cargo output. None when not recognised."""
    try:
        text = log.read_text(errors="replace")
    except OSError:
        return None
    ran = re.findall(r"^Ran (\d+) tests? in ", text, re.M)
    if ran:
        return sum(map(int, ran))
    cargo = re.findall(r"^test result: \w+\. (\d+) passed; (\d+) failed", text, re.M)
    if cargo:
        return sum(int(a) + int(b) for a, b in cargo)
    return None


def scrub(report: dict, paths) -> dict:
    """No machine paths leave the harness."""
    text = json.dumps(report)
    for path in sorted({str(p) for p in paths if p is not None and str(p) != "/"}, key=len, reverse=True):
        text = text.replace(json.dumps(path)[1:-1], "<path>")
    return json.loads(text)


def exit_code(report: dict) -> int:
    summary = report["summary"]
    return 0 if summary["complete"] and not summary["mismatched_rows"] and not report["simulation"] else 1


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", default=".", help="repository to read the pinned revision from")
    parser.add_argument("--revision", required=True, help="commit to test (pinned)")
    parser.add_argument("--work-parent", help="folder outside the repository for the disposable work folder")
    parser.add_argument("--recipes", nargs="+", choices=list(RECIPES))
    parser.add_argument("--cases", nargs="+", choices=CASES, default=list(CASES))
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--repeats", type=int, default=2)
    parser.add_argument("--ttl-ms", type=int, default=3_600_000)
    parser.add_argument("--producer", help="who runs this harness (a real, trusted identity)")
    parser.add_argument("--reviewer", help="who independently reviews its evidence (a different real identity)")
    parser.add_argument("--simulate-identities", action="store_true",
                        help="SIMULATION: use placeholder identities to exercise reuse; never qualifies")
    parser.add_argument("--node-modules", help="an existing installed node_modules folder to link")
    parser.add_argument("--source-label", default="unspecified", help="public name of the source, for the report")
    parser.add_argument("--out", help="write the report here instead of standard output")
    parser.add_argument("--keep-work", action="store_true")
    args = parser.parse_args(argv)
    if args.trials < 1 or args.repeats < 0 or args.ttl_ms < 0:
        parser.error("trials must be at least 1; repeats and ttl-ms can't be negative")
    if args.simulate_identities and (args.producer or args.reviewer):
        parser.error("--simulate-identities takes no --producer or --reviewer")
    work = Path(tempfile.mkdtemp(prefix="council-pilot-", dir=args.work_parent))
    try:
        pilot = Pilot(args.repo, args.revision, work, recipes=args.recipes, cases=args.cases,
                      trials=args.trials, repeats=args.repeats, ttl_ms=args.ttl_ms,
                      producer=args.producer, reviewer=args.reviewer, node_modules=args.node_modules,
                      source_label=args.source_label, simulate_identities=args.simulate_identities)
        report = pilot.run()
    except SetupError as problem:
        print(f"council pilot: {problem}", file=sys.stderr)
        return 2
    finally:
        if not args.keep_work:
            shutil.rmtree(work, ignore_errors=True)
    text = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.out:
        Path(args.out).write_text(text)
    else:
        sys.stdout.write(text)
    summary = report["summary"]
    if report["simulation"]:
        print("council pilot: SIMULATION, excluded from qualification", file=sys.stderr)
    print(f"council pilot: {summary['rows']} rows, {summary['reused_rows']} reused, "
          f"{summary['unknown_rows']} unknown, {len(summary['mismatched_rows'])} mismatched, "
          f"{'complete' if summary['complete'] else 'incomplete'} (observation only)", file=sys.stderr)
    return exit_code(report)


if __name__ == "__main__":
    sys.exit(main())
