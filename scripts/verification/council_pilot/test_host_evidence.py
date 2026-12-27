"""Tests for host_evidence: the adapter from Council host facts to evidence.reusable.

EVERY HOST FACT IN THIS FILE IS SYNTHETIC. The principals, accounts, threads,
sessions, digests, run ids and timestamps below are made-up fixtures that say
so in their text. None is a live Council identity, receipt, review or approval,
and nothing here shows that Council reused a real result.

What is real:
* ``evidence.reusable``, when ``evidence.py`` is beside this file (the pilot's
  own module). Tests that need it are skipped without it.
* Council's Rust contracts, when the checkout has ``src-tauri``: the tests read
  the struct fields of ``optimization/eligibility.rs`` and the key version,
  columns, key recipe and ``runs`` table of ``verify/mod.rs`` and compare them
  with the mirrors in ``host_evidence``. They only read; nothing is built.

Offline, standard library only:
    python3 -EsB -m unittest discover -s scripts/verification/council_pilot -p 'test_host_evidence.py'
"""
import ast
import copy
import hashlib
import importlib.util
import json
import pickle
import re
import shutil
import sqlite3
import tempfile
import unittest
from pathlib import Path

import host_evidence as he
from host_evidence import (Actor, Approval, Attestation, Binding, Current, FormalReview, Passes, Platform, Policy,
                           Ready, Receipt, Record, Scope, Snapshot, Target, VerifyRun)

HERE = Path(__file__).resolve().parent
RUST = HERE.parents[2] / "src-tauri" / "src"
ELIGIBILITY = RUST / "optimization" / "eligibility.rs"
VERIFY = RUST / "verify" / "mod.rs"
HAVE_EVIDENCE = (HERE / "evidence.py").is_file()
needs_evidence = unittest.skipUnless(HAVE_EVIDENCE, "evidence.py is not beside this file (it lives on the T432 line)")
needs_rust = unittest.skipUnless(ELIGIBILITY.is_file() and VERIFY.is_file(), "Council's Rust sources are not here")

# ---- SYNTHETIC fixtures: none of these is a live identity or digest ----------
NOW = 1_800_000_000_000
HEAD, BASE, MERGE, OLD = "1" * 40, "2" * 40, "3" * 40, "4" * 40
TREE, OTHER_TREE = "5" * 40, "6" * 40
POLICY, PLAN, AGG, RESULT, OTHER = ("sha256:" + c * 64 for c in "abcde")
ARGV = ["python3", "-EsB", "-m", "unittest", "discover", "-s", "scripts/verification/environment"]
TOOLCHAIN = "Python 0.0.0 (synthetic probe output)\n"
PLATFORM = Platform("linux", "x86_64")
SCOPE = Scope("synthetic-project", "synthetic-trust-domain", "synthetic/repository")
TARGET = Target(SCOPE, "synthetic-feature", "main", HEAD, BASE, MERGE, POLICY, 7, PLAN)
WORKER = Actor("synthetic-author-not-an-identity", "synthetic-account-1", "synthetic-worker-thread",
               "synthetic-session-1", 1, "codex")
REVIEWER = Actor("synthetic-reviewer-not-an-identity", "synthetic-account-2", "synthetic-review-thread",
                 "synthetic-session-2", 2, "claude")
SECOND = Actor("synthetic-second-reviewer-not-an-identity", "synthetic-account-3", "synthetic-review-thread-2",
               "synthetic-session-3", 1, "claude")
EXECUTOR = "synthetic-runner-not-an-identity"
APPROVER = "synthetic-approver-not-an-identity"
BINDING = Binding(TARGET, AGG)
HOST_NOW = NOW - 1_000


def request(**changes):
    base = {"recipe": "environment", "revision": HEAD, "tree": TREE, "toolchain": TOOLCHAIN,
            "command": list(ARGV), "dir": "", "now_ms": NOW}
    base.update(changes)
    return base


def run_row(run_id="vsynthetic001", argv=ARGV, folder="", **changes):
    key = he.verify_key(SCOPE.project, TREE, folder, argv, TOOLCHAIN, PLATFORM)
    row = VerifyRun(run_id, key, SCOPE.project, "synthetic-review-thread", " ".join(argv), folder, TREE,
                    "commit " + HEAD, "light", "passed", 0, NOW - 70_000, NOW - 69_000, NOW - 60_000,
                    "/synthetic/verification/logs/" + run_id + ".log", True, None)
    return row._replace(**changes)


def attestation(check="environment", run_id="vsynthetic001", **changes):
    return Attestation(check, "synthetic-runner-slot", run_id, RESULT, ())._replace(**changes)


def receipt(att=None, **changes):
    return Receipt(SCOPE.project, SCOPE.trust_domain, 7, PLAN, att or attestation(), EXECUTOR, 0,
                   NOW - 50_000, NOW - 40_000, NOW + 600_000)._replace(**changes)


def review_record(**changes):
    return Record(BINDING, WORKER, NOW - 30_000, NOW + 300_000)._replace(**changes)


def parts(**changes):
    """A complete, consistent SYNTHETIC host view for one required check."""
    att = attestation()
    base = dict(
        decision=he.SHADOW_READY,
        current=Current(TARGET, WORKER, HOST_NOW, he.CI_EXISTING, True),
        policy=Policy(POLICY, PLAN, ("environment",), 1, True),
        receipts=(receipt(att),),
        evidence=Ready(BINDING, (att,)),
        reviews=Passes((FormalReview(review_record(), REVIEWER),)),
        approval=Approval(review_record(), APPROVER),
        verifications=(run_row(),),
        platform=PLATFORM,
    )
    base.update(changes)
    return base


def two_checks(**changes):
    """The same view with a second required check, ``types``."""
    a, b = attestation(), attestation("types", "vsynthetic002")
    return parts(policy=Policy(POLICY, PLAN, ("environment", "types"), 1, True),
                 receipts=(receipt(a), receipt(b)), evidence=Ready(BINDING, (a, b)),
                 verifications=(run_row(), run_row("vsynthetic002", ["npm", "run", "check"])), **changes)


DEFAULT = object()


def assess(view=None, req=DEFAULT, module=he):
    view = parts() if view is None else view
    authority = module.bind_synthetic(lambda: module.Snapshot(**view))
    return module.assess(authority, request() if req is DEFAULT else req)


def fresh_module(case, with_evidence=True):
    """A private copy of the module in its own folder, with or without evidence.py beside it."""
    folder = Path(tempfile.mkdtemp(prefix="council-pilot-host-evidence-"))
    case.addCleanup(shutil.rmtree, folder, True)
    shutil.copy(HERE / "host_evidence.py", folder / "host_evidence.py")
    if with_evidence:
        shutil.copy(HERE / "evidence.py", folder / "evidence.py")
    spec = importlib.util.spec_from_file_location(f"host_evidence_copy_{folder.name}", folder / "host_evidence.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def rebuilt(module, view):
    """The synthetic view rebuilt with another module copy's own types."""
    def convert(value):
        if isinstance(value, tuple) and hasattr(value, "_fields"):
            return getattr(module, type(value).__name__)(*[convert(v) for v in value])
        if type(value) is tuple:
            return tuple(convert(v) for v in value)
        return value
    return {k: convert(v) for k, v in view.items()}


class Reviewer2(tuple):
    pass


class FancyReceipt(Receipt):
    pass


@needs_evidence
class Accepts(unittest.TestCase):
    def test_consistent_synthetic_view_is_accepted_but_never_reusable(self):
        out = assess()
        self.assertEqual((out.accepted, out.reason), (True, "ok"))
        self.assertTrue(out.synthetic)
        self.assertEqual(out.basis, "synthetic")
        self.assertFalse(out.reusable)
        self.assertFalse(out.authorizes_activation)
        self.assertEqual(out.now_ms, NOW)

    def test_bool_helper_is_false_for_a_synthetic_authority(self):
        authority = he.bind_synthetic(lambda: Snapshot(**parts()))
        self.assertTrue(he.assess(authority, request()).accepted)
        self.assertIs(he.reusable(authority, request()), False)

    def test_projection_passes_the_real_evidence_check_and_tampering_fails_it(self):
        import evidence
        out = assess()
        self.assertIs(evidence.reusable(out.expected, out.record, out.now_ms), True)
        self.assertEqual(set(out.expected), set(evidence.EXPECTED_FIELDS))
        self.assertEqual(set(out.record), set(evidence.RECORD_FIELDS))
        for field in evidence.BINDINGS:
            with self.subTest(field=field):
                self.assertIs(evidence.reusable(out.expected, {**out.record, field: "synthetic-other"}, NOW), False)
        self.assertIs(evidence.reusable(out.expected, out.record, out.record["expires_ms"]), False)

    def test_projection_takes_each_side_from_its_own_source(self):
        out = assess()
        self.assertEqual(out.expected["producer"], EXECUTOR)
        self.assertEqual(out.expected["reviewer"], APPROVER)
        self.assertEqual(out.expected["policy"], POLICY)
        self.assertEqual(out.record["run_id"], "vsynthetic001")
        self.assertEqual(out.record["revision"], HEAD)
        self.assertEqual(out.record["tree"], TREE)
        self.assertEqual(out.record["command"], ARGV)
        self.assertEqual(out.record["toolchain"], "council-verify-key:" + run_row().key)
        self.assertEqual(out.record["completed_ms"], NOW - 50_000)

    def test_expiry_is_the_earliest_and_is_never_extended(self):
        view = parts(approval=Approval(review_record(valid_until_ms=NOW + 5), APPROVER))
        self.assertEqual(assess(view).record["expires_ms"], NOW + 5)
        view = parts(receipts=(receipt(valid_until_ms=NOW + 3),))
        self.assertEqual(assess(view).record["expires_ms"], NOW + 3)

    def test_two_required_checks_and_two_reviews(self):
        view = two_checks(reviews=Passes((FormalReview(review_record(), REVIEWER),
                                          FormalReview(review_record(), SECOND))))
        view["policy"] = view["policy"]._replace(minimum_reviews=2)
        self.assertTrue(assess(view).accepted)
        out = assess(view, request(recipe="types", command=["npm", "run", "check"]))
        self.assertEqual((out.accepted, out.record["run_id"]), (True, "vsynthetic002"))

    def test_expiry_counts_every_required_receipt(self):
        view = two_checks()
        view["receipts"] = (view["receipts"][0], view["receipts"][1]._replace(valid_until_ms=NOW + 7))
        self.assertEqual(assess(view).record["expires_ms"], NOW + 7)
        out = assess(view, request(recipe="types", command=["npm", "run", "check"]))
        self.assertEqual(out.record["expires_ms"], NOW + 7)


class Authority(unittest.TestCase):
    """Without a handle this module issued, nothing is read and nothing is accepted."""

    def refused(self, authority, reason="no_host_authority"):
        out = he.assess(authority, request())
        self.assertEqual((out.accepted, out.reusable, out.reason), (False, False, reason))
        self.assertIs(he.reusable(authority, request()), False)

    def test_things_that_are_not_an_authority(self):
        snapshot = Snapshot(**parts())
        handle = he.bind_synthetic(lambda: snapshot)
        for name, value in [
            ("nothing", None), ("flag", True), ("cli string", "--host-authority=council"),
            ("claimed name", "host_process"), ("path", HERE / "host.json"), ("payload", parts()),
            ("json", json.dumps({"decision": "shadow_ready"})), ("snapshot itself", snapshot),
            ("snapshot function", lambda: snapshot), ("home-made handle", he.Authority()),
            ("handle class", he.Authority), ("list of handle", [handle]),
        ]:
            with self.subTest(name):
                self.refused(value)

    def test_handle_cannot_be_copied_serialized_or_subclassed(self):
        handle = he.bind_synthetic(lambda: Snapshot(**parts()))
        for clone in (copy.copy, copy.deepcopy, pickle.dumps):
            with self.subTest(clone.__name__):
                self.assertRaises(TypeError, clone, handle)
        with self.assertRaises(TypeError):
            class Mine(he.Authority):
                pass

    def test_no_callback_becomes_host_authority(self):
        view = parts()
        for module in (he, fresh_module(self, with_evidence=HAVE_EVIDENCE)):
            mine = rebuilt(module, view)
            for name, value in [("snapshot function", lambda: module.Snapshot(**mine)), ("snapshot", mine),
                                ("claim", "host_process"), ("nothing", None)]:
                with self.subTest(name, module=module.__name__):
                    handle = module.bind_host(value)
                    self.assertIsNone(handle)
                    out = module.assess(handle, request())
                    self.assertEqual((out.accepted, out.reusable, out.reason), (False, False, "no_host_authority"))
            self.assertFalse(hasattr(module, "_HOST_BOUND"))

    @needs_evidence
    def test_no_accepted_outcome_is_reusable(self):
        out = assess()
        self.assertEqual((out.accepted, out.basis, out.reusable), (True, "synthetic", False))
        for forged in (out._replace(synthetic=False), out._replace(synthetic=False, basis="host_process")):
            self.assertFalse(forged.reusable)

    def test_revoked_handle(self):
        handle = he.bind_synthetic(lambda: Snapshot(**parts()))
        he.revoke(handle)
        self.refused(handle)
        he.revoke(handle)
        he.revoke("unknown")

    def test_binding_needs_a_function(self):
        for value in (None, "snapshot", parts(), Snapshot(**parts()), Snapshot):
            with self.subTest(value=type(value).__name__):
                self.assertIsNone(he.bind_synthetic(value))

    @needs_evidence
    def test_snapshot_that_is_data_or_fails(self):
        view = parts()

        def boom():
            raise RuntimeError("synthetic host lookup failure")

        for name, fn, reason in [
            ("dict", lambda: view, "unverified_payload"),
            ("json", lambda: json.dumps({"decision": "shadow_ready"}), "unverified_payload"),
            ("plain tuple", lambda: tuple(Snapshot(**view)), "unverified_payload"),
            ("none", lambda: None, "unverified_payload"),
            ("raises", boom, "uncertain"),
        ]:
            with self.subTest(name):
                self.refused(he.bind_synthetic(fn), reason)

    def test_missing_evidence_module_fails_closed(self):
        if HAVE_EVIDENCE:
            module = fresh_module(self, with_evidence=False)
            out = assess(rebuilt(module, parts()), module=module)
        else:
            out = assess()
        self.assertEqual((out.accepted, out.reason), (False, "no_evidence_module"))

    @needs_evidence
    def test_evidence_module_that_does_not_say_true_fails_closed(self):
        for body, reason in [("def reusable(expected, record, now_ms):\n    return 1\n", "evidence_refused"),
                             ("def reusable(expected, record, now_ms):\n    raise ValueError\n", "uncertain"),
                             ("reusable = True\n", "no_evidence_module"), ("(\n", "uncertain")]:
            with self.subTest(body=body):
                module = fresh_module(self)
                Path(module.__file__).with_name("evidence.py").write_text(body, encoding="utf-8")
                out = assess(rebuilt(module, parts()), module=module)
                self.assertEqual((out.accepted, out.reason), (False, reason))


class Requests(unittest.TestCase):
    def test_malformed_requests(self):
        good = request()
        cases = [("none", None), ("json", json.dumps(good)), ("list", list(good.items())),
                 ("missing", {k: v for k, v in good.items() if k != "tree"}),
                 ("extra", {**good, "producer": "synthetic"}), ("authority key", {**good, "authority": True})]
        cases += [("recipe " + repr(v), request(recipe=v)) for v in (None, "", "two words", 1, b"environment")]
        cases += [("revision " + repr(v), request(revision=v))
                  for v in (None, "HEAD", "main", HEAD[:12], HEAD.upper().replace("1", "A"), "0" * 40, "g" * 40)]
        cases += [("tree " + repr(v), request(tree=v)) for v in (None, "", "0" * 40, TREE[:7])]
        cases += [("toolchain " + repr(v), request(toolchain=v)) for v in (None, 1, b"Python", ["Python"])]
        cases += [("command " + repr(v), request(command=v))
                  for v in (None, " ".join(ARGV), [], [""], ["python3", None], tuple(ARGV), ["python3", "a\nb"])]
        cases += [("dir " + repr(v), request(dir=v))
                  for v in (None, "/abs", "..", "a/../b", "a//b", "a/", ".", "a\\b", "a\x00")]
        cases += [("now " + repr(v), request(now_ms=v)) for v in (None, 0, -1, True, 1.5, str(NOW), he.MAX_MS + 1)]
        for name, req in cases:
            with self.subTest(name):
                out = assess(req=req)
                self.assertEqual((out.accepted, out.reason), (False, "request"))


def change(key, **changes):
    def apply(view):
        view[key] = view[key]._replace(**changes)
    return apply


def change_receipt(**changes):
    def apply(view):
        view["receipts"] = (view["receipts"][0]._replace(**changes),) + view["receipts"][1:]
    return apply


def change_run(**changes):
    def apply(view):
        view["verifications"] = (view["verifications"][0]._replace(**changes),) + view["verifications"][1:]
    return apply


def change_review(reviewer=None, **record):
    def apply(view):
        first = view["reviews"].reviews[0]
        first = FormalReview(first.record._replace(**record), reviewer or first.reviewer)
        view["reviews"] = Passes((first,) + view["reviews"].reviews[1:])
    return apply


def change_approval(principal=APPROVER, **record):
    def apply(view):
        view["approval"] = Approval(view["approval"].record._replace(**record), principal)
    return apply


def put(key, value):
    def apply(view):
        view[key] = value
    return apply


def current_target(**changes):
    def apply(view):
        view["current"] = view["current"]._replace(target=TARGET._replace(**changes))
    return apply


OTHER_BINDING = Binding(TARGET, OTHER)
MOVED = Binding(TARGET._replace(source_revision=OLD), AGG)

# (what is wrong, how the SYNTHETIC view is changed, the reason the adapter must give)
HOST_NEGATIVES = [
    # the host's own decision and mode
    ("host did not say shadow ready", put("decision", "require_existing_ci"), "host_decision"),
    ("host decision is truthy but not the word", put("decision", True), "host_decision"),
    ("ci unavailable", change("current", ci="unavailable"), "no_existing_ci"),
    ("ci failed", change("current", ci="failed"), "no_existing_ci"),
    ("shadow evaluation switched off", change("current", shadow_enabled=False), "shadow_disabled"),
    ("shadow flag is 1, not True", change("current", shadow_enabled=1), "shadow_disabled"),
    ("no current target", put("current", None), "unknown_target"),
    ("branch equals base", current_target(base_branch="synthetic-feature"), "unknown_target"),
    ("short source revision", current_target(source_revision=HEAD[:12]), "unknown_target"),
    # same principal in two roles
    ("executor is the worker", change_receipt(executor_principal=WORKER.principal), "same_principal"),
    ("reviewer is the worker", change_review(REVIEWER._replace(principal=WORKER.principal)), "same_principal"),
    ("reviewer shares the worker's account", change_review(REVIEWER._replace(account=WORKER.account)),
     "same_principal"),
    ("reviewer shares the worker's thread", change_review(REVIEWER._replace(thread=WORKER.thread)), "same_principal"),
    ("reviewer shares the worker's session", change_review(REVIEWER._replace(session=WORKER.session)),
     "same_principal"),
    ("reviewer ran the check", change_review(REVIEWER._replace(principal=EXECUTOR)), "same_principal"),
    ("approver is the worker", change_approval(WORKER.principal), "same_principal"),
    ("approver is the reviewer", change_approval(REVIEWER.principal), "same_principal"),
    ("approver ran the check", change_approval(EXECUTOR), "same_principal"),
    ("two reviews by one account",
     put("reviews", Passes((FormalReview(review_record(), REVIEWER),
                            FormalReview(review_record(), SECOND._replace(account=REVIEWER.account))))),
     "same_principal"),
    ("reviewer on the worker's provider", change_review(REVIEWER._replace(provider="codex")), "review_provider"),
    ("unknown provider", change_review(REVIEWER._replace(provider="other")), "review"),
    # stale
    ("receipt expired", change_receipt(valid_until_ms=HOST_NOW), "receipt_expired"),
    ("receipt checked in the future", change_receipt(checked_ms=HOST_NOW + 1), "receipt_time"),
    ("receipt completed after it was checked", change_receipt(completed_ms=NOW - 39_999), "receipt_time"),
    ("review expired", change_review(valid_until_ms=HOST_NOW), "review_stale"),
    ("review issued before the run completed", change_review(issued_ms=NOW - 50_001), "review_stale"),
    ("review issued in the future", change_review(issued_ms=HOST_NOW + 1), "review_stale"),
    ("review for an earlier worker generation", change_review(worker=WORKER._replace(generation=2)), "review_stale"),
    ("approval expired", change_approval(valid_until_ms=HOST_NOW), "approval_stale"),
    ("approval issued before the run completed", change_approval(issued_ms=NOW - 50_001), "approval_stale"),
    ("expired between the host's clock and the caller's", change_receipt(valid_until_ms=NOW - 500),
     "evidence_refused"),
    ("approval expired between the two clocks", change_approval(valid_until_ms=NOW), "evidence_refused"),
    ("review expired between the two clocks", change_review(valid_until_ms=NOW), "evidence_refused"),
    ("run finished after the receipt was checked", change_run(finished_ms=NOW - 39_999), "run_time"),
    ("run never started", change_run(started_ms=None), "run_time"),
    # replayed
    ("receipt of an earlier head generation", change_receipt(head_generation=6), "receipt_generation"),
    ("run interrupted", change_run(state="interrupted", reusable=False, exit_code=None), "run_not_passed"),
    ("run passed but its tree moved", change_run(reusable=False), "run_not_passed"),
    ("run failed", change_run(state="failed", exit_code=1, reusable=False), "run_not_passed"),
    ("run marked reusable with a failing exit code", change_run(exit_code=1), "run_not_passed"),
    ("reusable is 1, not True", change_run(reusable=1), "run"),
    ("one run id recorded twice", put("verifications", (run_row(), run_row())), "run"),
    # recipe
    ("receipt for another check", change_receipt(run=attestation("rust")), "receipt_recipe"),
    ("policy requires another check", change("policy", required=("rust",)), "evidence"),
    ("policy requires a check with no receipt", change("policy", required=("environment", "rust")), "evidence"),
    ("policy names a check twice", change("policy", required=("environment", "environment")), "policy"),
    # artifact
    ("receipt binds another result", change_receipt(run=attestation(result_binding=OTHER)), "receipt_artifact"),
    ("receipt names another executor slot", change_receipt(run=attestation(executor="synthetic-other-slot")),
     "receipt_artifact"),
    ("receipt has other dependencies",
     change_receipt(run=attestation(dependencies=(("synthetic-component", "synthetic-key"),))), "receipt_artifact"),
    ("review of another aggregate", change_review(binding=OTHER_BINDING), "review_stale"),
    ("approval of another aggregate", change_approval(binding=OTHER_BINDING), "approval_stale"),
    ("evidence for another aggregate", put("evidence", Ready(OTHER_BINDING, (attestation(),))), "review_stale"),
    ("run of another tree", change_run(tree=OTHER_TREE), "artifact"),
    ("aggregate is not a digest", put("evidence", Ready(Binding(TARGET, "synthetic"), (attestation(),))), "evidence"),
    # revision
    ("evidence for another revision", put("evidence", Ready(MOVED, (attestation(),))), "evidence"),
    ("review of another revision", change_review(binding=MOVED), "review_stale"),
    ("approval of another revision", change_approval(binding=MOVED), "approval_stale"),
    ("run of another commit", change_run(source="commit " + OLD), "revision"),
    ("run of a worktree, not a pinned commit", change_run(source="worktree"), "run_not_pinned"),
    ("run source is a branch name", change_run(source="commit main"), "run_not_pinned"),
    # policy
    ("protected policy has another revision", change("policy", revision=OTHER), "policy"),
    ("protected policy has another plan", change("policy", plan_binding=OTHER), "policy"),
    ("candidate changed the policy", current_target(policy_revision=OTHER), "policy"),
    ("candidate changed the plan", current_target(plan_binding=OTHER), "policy"),
    ("no policy", put("policy", None), "policy"),
    ("policy wants no review", change("policy", minimum_reviews=0), "policy"),
    ("fewer reviews than the policy wants", change("policy", minimum_reviews=2), "review"),
    ("receipt under another plan", change_receipt(plan_binding=OTHER), "receipt_plan"),
    # run
    ("receipt of another project", change_receipt(project="synthetic-other-project"), "receipt_scope"),
    ("receipt of another trust domain", change_receipt(trust_domain="synthetic-other-domain"), "receipt_scope"),
    ("receipt with a failing exit code", change_receipt(exit_code=1), "receipt_failed"),
    ("receipt exit code is False", change_receipt(exit_code=False), "receipts"),
    ("host has no record of the run", put("verifications", ()), "run"),
    ("host records only another run", change_run(id="vsynthetic999"), "run"),
    ("run of another project", change_run(project_id="synthetic-other-project"), "run_project"),
    ("run of another command", change_run(command="python3 -m unittest"), "run_command"),
    ("run in another folder", change_run(dir="src-tauri"), "run_folder"),
    ("run keyed differently", change_run(key="f" * 64), "run_key"),
    ("run on another platform", put("platform", Platform("linux", "aarch64")), "run_key"),
    ("no platform", put("platform", ("linux", "x86_64")), "platform"),
    # unverified payloads in place of typed facts
    ("receipt as a dict", put("receipts", (receipt()._asdict(),)), "receipts"),
    ("receipt as json", put("receipts", (json.dumps(receipt()._asdict(), default=list),)), "receipts"),
    ("receipt as a plain tuple", put("receipts", (tuple(receipt()),)), "receipts"),
    ("receipt subclass", put("receipts", (FancyReceipt(*receipt()),)), "receipts"),
    ("receipts as a list", put("receipts", [receipt()]), "receipts"),
    ("no receipts", put("receipts", None), "receipts"),
    ("no receipt for the one check", put("receipts", ()), "receipts"),
    ("evidence still requires verification", put("evidence", "requires_verification"), "evidence"),
    ("evidence blocked", put("evidence", None), "evidence"),
    ("evidence as a dict", put("evidence", {"binding": BINDING, "runs": (attestation(),)}), "evidence"),
    ("reviews unknown", put("reviews", "unknown"), "review"),
    ("reviews as a bare tuple", put("reviews", (FormalReview(review_record(), REVIEWER),)), "review"),
    ("review as a dict", put("reviews", Passes(({"reviewer": REVIEWER},))), "review"),
    ("reviewer as a plain tuple", change_review(Reviewer2(REVIEWER)), "review"),
    ("no approval", put("approval", None), "approval"),
    ("approval as a string", put("approval", "approved by synthetic-approver"), "approval"),
    ("approval principal with a space", change_approval("synthetic approver"), "approval"),
    ("run as a dict", put("verifications", (run_row()._asdict(),)), "run"),
    ("run as an untyped row", put("verifications", (tuple(run_row()),)), "run"),
    ("current as a dict", put("current", {"target": TARGET, "worker": WORKER}), "unknown_target"),
    ("clock is a string", change("current", now_ms=str(HOST_NOW)), "unknown_target"),
    ("worker generation zero", change("current", worker=WORKER._replace(generation=0)), "unknown_target"),
]

REQUEST_NEGATIVES = [
    ("recipe the policy does not require", request(recipe="rust"), "recipe"),
    ("another revision", request(revision=OLD), "revision"),
    ("another tree", request(tree=OTHER_TREE), "artifact"),
    ("another toolchain", request(toolchain="Python 9.9.9 (synthetic)\n"), "run_key"),
    ("no toolchain output", request(toolchain=""), "run_key"),
    ("another command", request(command=["python3", "-m", "unittest"]), "run_command"),
    ("same text, split into other arguments", request(command=["python3", "-EsB -m"] + ARGV[3:]), "run_key"),
    ("another folder", request(dir="src-tauri"), "run_folder"),
    ("snapshot older than allowed", request(now_ms=HOST_NOW + he.MAX_SNAPSHOT_AGE_MS + 1), "stale_snapshot"),
    ("caller's clock behind the host's", request(now_ms=HOST_NOW - 1), "stale_snapshot"),
]


@needs_evidence
class FailsClosed(unittest.TestCase):
    def test_the_unchanged_view_is_accepted(self):
        self.assertTrue(assess().accepted, "the negatives below would prove nothing otherwise")

    def test_host_negatives(self):
        for name, apply, reason in HOST_NEGATIVES:
            with self.subTest(name):
                view = parts()
                apply(view)
                out = assess(view)
                self.assertEqual((out.accepted, out.reusable, out.reason), (False, False, reason))
                self.assertEqual((out.expected, out.record, out.now_ms), (None, None, None))

    def test_request_negatives(self):
        for name, req, reason in REQUEST_NEGATIVES:
            with self.subTest(name):
                out = assess(req=req)
                self.assertEqual((out.accepted, out.reason), (False, reason))

    def test_snapshot_at_the_age_limit_is_still_accepted(self):
        view = parts(receipts=(receipt(checked_ms=NOW - 60_000 - 1, completed_ms=NOW - 61_000),),
                     reviews=Passes((FormalReview(review_record(issued_ms=NOW - 60_000), REVIEWER),)),
                     approval=Approval(review_record(issued_ms=NOW - 60_000), APPROVER),
                     current=Current(TARGET, WORKER, NOW - he.MAX_SNAPSHOT_AGE_MS, he.CI_EXISTING, True),
                     verifications=(run_row(finished_ms=NOW - 62_000),))
        self.assertEqual(assess(view).reason, "ok")

    def test_one_run_cannot_serve_two_receipts(self):
        view = two_checks()
        a, b = attestation(), attestation("types", "vsynthetic001")
        view.update(receipts=(receipt(a), receipt(b)), evidence=Ready(BINDING, (a, b)))
        self.assertEqual(assess(view).reason, "replayed_run")

    def test_one_bad_receipt_refuses_every_recipe(self):
        view = two_checks()
        view["receipts"] = (view["receipts"][0], view["receipts"][1]._replace(exit_code=1))
        self.assertEqual(assess(view).reason, "receipt_failed")

    def test_another_required_receipt_expired_between_the_two_clocks(self):
        # The requested recipe's own receipt is fresh; the other required one ran out before the caller's now.
        for other_expiry in (NOW - 500, NOW):
            with self.subTest(other_expiry=other_expiry):
                view = two_checks()
                view["receipts"] = (view["receipts"][0], view["receipts"][1]._replace(valid_until_ms=other_expiry))
                out = assess(view)
                self.assertEqual((out.accepted, out.reason), (False, "evidence_refused"))
        view = two_checks()
        view["receipts"] = (view["receipts"][0], view["receipts"][1]._replace(valid_until_ms=HOST_NOW))
        self.assertEqual(assess(view).reason, "receipt_expired")
        view = two_checks()
        view["receipts"] = (view["receipts"][0], view["receipts"][1]._replace(valid_until_ms=NOW + 1))
        self.assertEqual(assess(view).reason, "ok")

    def series(self):
        """One authority and a host clock that the test moves by hand."""
        views = []
        authority = he.bind_synthetic(lambda: Snapshot(**views[-1]))

        def reason(view, host_now=None):
            if host_now is not None:
                view["current"] = view["current"]._replace(now_ms=host_now)
            views.append(view)
            return he.assess(authority, request()).reason

        return reason

    def test_a_snapshot_is_used_once(self):
        reason = self.series()
        first = parts()
        self.assertEqual(reason(first), "ok")
        self.assertEqual(reason(first), "replayed_snapshot", "the very same snapshot again")
        self.assertEqual(reason(parts()), "replayed_snapshot", "an equal snapshot again")
        self.assertEqual(reason(parts(), HOST_NOW - 1), "replayed_snapshot", "an earlier snapshot")
        self.assertEqual(reason(parts(), HOST_NOW + 1), "ok", "a later snapshot from the host")
        self.assertEqual(reason(parts(), HOST_NOW + 1), "replayed_snapshot")
        self.assertEqual(reason(parts(), HOST_NOW), "replayed_snapshot")

    def test_a_refused_snapshot_is_spent_too(self):
        reason = self.series()
        stopped = parts()
        change("current", shadow_enabled=False)(stopped)
        self.assertEqual(reason(stopped), "shadow_disabled")
        self.assertEqual(reason(parts()), "replayed_snapshot")

    def test_replayed_head_generations_on_one_authority(self):
        reason = self.series()

        def at_generation(generation, target=TARGET):
            target = target._replace(head_generation=generation)
            binding, att = Binding(target, AGG), attestation()
            record = Record(binding, WORKER, NOW - 30_000, NOW + 300_000)
            return parts(receipts=(receipt(att, head_generation=generation),), evidence=Ready(binding, (att,)),
                         reviews=Passes((FormalReview(record, REVIEWER),)), approval=Approval(record, APPROVER),
                         current=Current(target, WORKER, HOST_NOW, he.CI_EXISTING, True))

        self.assertEqual(reason(parts(), HOST_NOW + 1), "ok")
        self.assertEqual(reason(at_generation(8), HOST_NOW + 2), "ok")
        self.assertEqual(reason(at_generation(7), HOST_NOW + 3), "replayed_generation",
                         "an earlier head must not come back")
        self.assertEqual(reason(parts(), HOST_NOW + 4), "replayed_generation")
        moved = at_generation(8, TARGET._replace(branch="synthetic-other-branch"))
        self.assertEqual(reason(moved, HOST_NOW + 5), "replayed_generation", "one generation must not name two targets")
        self.assertEqual(reason(at_generation(8), HOST_NOW + 6), "ok")
        self.assertEqual(reason(at_generation(9), HOST_NOW + 7), "ok")

    def test_refusals_leave_no_way_back_in_for_a_later_good_snapshot_of_an_old_head(self):
        reason = self.series()
        ahead = parts()
        current_target(head_generation=9)(ahead)  # refused later (evidence names generation 7) but seen
        self.assertEqual(reason(ahead, HOST_NOW + 1), "evidence")
        self.assertEqual(reason(parts(), HOST_NOW + 2), "replayed_generation")

    def test_never_raises_on_hostile_values(self):
        class Hostile:
            def __eq__(self, other):
                raise RuntimeError("synthetic")

            def __hash__(self):
                raise RuntimeError("synthetic")

            def __len__(self):
                raise RuntimeError("synthetic")

        bad = Hostile()
        for key in parts():
            with self.subTest(key):
                view = parts()
                view[key] = bad
                self.assertFalse(assess(view).accepted)
        for key in request():
            with self.subTest(request=key):
                self.assertFalse(assess(req=request(**{key: bad})).accepted)
        self.assertFalse(he.assess(bad, request()).accepted)
        self.assertFalse(he.assess(he.bind_synthetic(lambda: Snapshot(**parts())), bad).accepted)

    def test_caller_values_are_not_changed(self):
        view, req = parts(), request()
        before_view, before_req = copy.deepcopy(view), copy.deepcopy(req)
        out = assess(view, req)
        out.expected["command"].append("synthetic")
        out.record["command"].append("synthetic")
        self.assertEqual((view, req), (before_view, before_req))


class Module(unittest.TestCase):
    """What the module itself may touch."""

    def setUp(self):
        self.tree = ast.parse((HERE / "host_evidence.py").read_text(encoding="utf-8"))

    def test_imports_are_standard_library_and_few(self):
        names = set()
        for node in ast.walk(self.tree):
            if isinstance(node, ast.Import):
                names.update(alias.name for alias in node.names)
            elif isinstance(node, ast.ImportFrom):
                names.add(node.module)
        self.assertEqual(names, {"hashlib", "os", "threading", "typing"})

    def test_no_environment_clock_process_or_command_line(self):
        attributes = {node.attr for node in ast.walk(self.tree) if isinstance(node, ast.Attribute)}
        self.assertFalse(attributes & {"environ", "getenv", "argv", "system", "popen", "time", "urlopen", "connect"})
        called = {node.func.id for node in ast.walk(self.tree)
                  if isinstance(node, ast.Call) and isinstance(node.func, ast.Name)}
        self.assertFalse(called & {"eval", "input", "__import__"})
        opens = [node for node in ast.walk(self.tree) if isinstance(node, ast.Call)
                 and isinstance(node.func, ast.Name) and node.func.id in ("open", "exec")]
        self.assertEqual(len(opens), 2, "one open and one exec, both for the sibling evidence.py")
        self.assertFalse(any(isinstance(node, ast.If) and "__main__" in ast.dump(node.test)
                             for node in ast.walk(self.tree)), "the adapter has no command line")

    def test_only_the_sibling_evidence_file_is_named(self):
        texts = {node.value for node in ast.walk(self.tree)
                 if isinstance(node, ast.Constant) and isinstance(node.value, str) and node.value.endswith(".py")}
        self.assertEqual(texts, {"evidence.py"})

    def test_verify_key_recipe(self):
        h = hashlib.sha256()
        h.update(b"council-verify-v1\0linux\0x86_64\0p\0t\0src-tauri\0rustc 1\n\0cargo\1test\1--lib\1")
        self.assertEqual(he.verify_key("p", "t", "src-tauri", ["cargo", "test", "--lib"], "rustc 1\n", PLATFORM),
                         h.hexdigest())
        self.assertNotEqual(he.verify_key("p", "t", "", ["a b"], "", PLATFORM),
                            he.verify_key("p", "t", "", ["a", "b"], "", PLATFORM))


def rust_struct(text, name):
    body = re.search(r"pub struct %s(?:<'a>)?\s*\{(.*?)\n\}" % name, text, re.S)
    return tuple(re.findall(r"^\s*pub (\w+):", body.group(1), re.M)) if body else None


@needs_rust
class RustContracts(unittest.TestCase):
    """The mirrors against Council's real Rust sources in this checkout. Read only."""

    def test_eligibility_structs_have_the_mirrored_fields(self):
        text = ELIGIBILITY.read_text(encoding="utf-8")
        for mirror in (Scope, Target, Actor, Current, Policy, Attestation, Receipt, Binding, Record, FormalReview,
                       Approval):
            with self.subTest(mirror.__name__):
                self.assertEqual(rust_struct(text, mirror.__name__), mirror._fields)

    def test_eligibility_states_the_adapter_names(self):
        text = ELIGIBILITY.read_text(encoding="utf-8")
        for needle in ("pub trait Host", "fn current(&self)", "fn policy(&self)", "fn receipts(&self)",
                       "fn evidence(&self)", "fn reviews(&self)", "fn approval(&self)", "ShadowReady,",
                       "Ready(Binding<'a>, &'a [Attestation<'a>])", "Passes(&'a [FormalReview<'a>])",
                       "Existing,", "Claude,", "Codex,", "const MAX_CHECKS: usize = 4096;",
                       "const MAX_REVIEWS: usize = 64;"):
            with self.subTest(needle):
                self.assertIn(needle, text)
        self.assertEqual((he.MAX_CHECKS, he.MAX_REVIEWS), (4096, 64))

    def test_eligibility_rules_the_adapter_repeats_are_still_there(self):
        text = re.sub(r"\s+", " ", ELIGIBILITY.read_text(encoding="utf-8"))
        for rule in ("receipt.executor_principal == live.worker.principal", "receipt.exit_code != 0",
                     "receipt.completed_ms > receipt.checked_ms", "receipt.checked_ms > live.now_ms",
                     "live.now_ms >= receipt.valid_until_ms", "receipt.head_generation != target.head_generation",
                     "receipt.plan_binding != target.plan_binding", "!ids.insert(run.run_id)",
                     "expected.remove(run.check_id) != Some(run)", "!actor.independent(&live.worker)",
                     "executors.contains(actor.principal)", "approval.principal == live.worker.principal",
                     "executors.contains(approval.principal)", "completed_ms <= self.issued_ms",
                     "live.now_ms < self.valid_until_ms", "policy.revision != target.policy_revision"):
            with self.subTest(rule):
                self.assertIn(rule, text)

    def test_verify_record_columns_key_version_and_key_recipe(self):
        text = VERIFY.read_text(encoding="utf-8")
        self.assertEqual(re.search(r'const KEY_VERSION: &str = "([^"]+)";', text).group(1), he.KEY_VERSION)
        columns = tuple(re.search(r'const COLUMNS: &str = "([^"]+)";', text).group(1).split(", "))
        self.assertEqual(columns, he.VERIFY_COLUMNS)
        self.assertEqual(VerifyRun._fields, he.VERIFY_COLUMNS)
        self.assertEqual(rust_struct(text, "Record"), he.VERIFY_COLUMNS)
        flat = re.sub(r"\s+", " ", text)
        for needle in ("for part in [KEY_VERSION, std::env::consts::OS, std::env::consts::ARCH, project, tree, dir, "
                       "toolchain] { h.update(part.as_bytes()); h.update([0]); }",
                       "for a in argv { h.update(a.as_bytes()); h.update([1]); }",
                       'command: argv.join(" ")', 'format!("commit {sha}")',
                       'r.reusable = r.state == "passed" && unstable.is_none();', '"passed"'):
            with self.subTest(needle):
                self.assertIn(needle, flat)

    @needs_evidence
    def test_a_row_of_the_real_runs_table_is_consumed(self):
        text = VERIFY.read_text(encoding="utf-8")
        table = re.search(r"CREATE TABLE IF NOT EXISTS runs \(.*?\);", text, re.S).group(0)
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.execute(table)
        row = run_row()
        marks = ",".join("?" * len(he.VERIFY_COLUMNS))
        columns = ", ".join(he.VERIFY_COLUMNS)
        db.execute(f"INSERT INTO runs ({columns}) VALUES ({marks})", tuple(row[:15]) + (1, None))
        stored = he.verify_run_from_row(db.execute(f"SELECT {columns} FROM runs WHERE id=?", (row.id,)).fetchone())
        self.assertEqual(stored, row)
        self.assertEqual(assess(parts(verifications=(stored,))).reason, "ok")
        db.execute("UPDATE runs SET state='interrupted', reusable=0 WHERE state IN ('queued','running','passed')")
        stopped = he.verify_run_from_row(db.execute(f"SELECT {columns} FROM runs").fetchone())
        self.assertEqual(assess(parts(verifications=(stopped,))).reason, "run_not_passed")
        self.assertRaises(ValueError, he.verify_run_from_row, list(row))
        self.assertRaises(ValueError, he.verify_run_from_row, tuple(row))


if __name__ == "__main__":
    unittest.main()
