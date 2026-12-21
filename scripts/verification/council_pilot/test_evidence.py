"""Corruption, substitution, stale reuse and self-approval against tiny in-memory fixtures."""
import ast
import copy
from pathlib import Path
import unittest

import evidence
from evidence import reusable

NOW = 1_800_000_000_000


def expected(**changes):
    base = {
        "recipe": "rust-unit",
        "revision": "1cee260885621c2fb770e4082576cfd2cd09b4cd",
        "tree": "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        "toolchain": "rustc 1.90.0\nhost: x86_64-unknown-linux-gnu\n",
        "environment": "linux-x86_64/image-a",
        "policy": "policy-7",
        "producer": "worker-a",
        "reviewer": "reviewer-b",
        "run_id": "v0123456789ab",
        "command": ["cargo", "test", "--lib"],
    }
    base.update(changes)
    return base


def record(**changes):
    base = expected()
    base.update(status="pass", completed_ms=NOW - 60_000, expires_ms=NOW + 60_000)
    base.update(changes)
    return base


def without(fields, key):
    return {k: v for k, v in fields.items() if k != key}


class Text(str):
    pass


class Number(int):
    pass


class Fields(dict):
    pass


class Argv(list):
    pass


# Values no binding may hold.
BAD_TEXT = [None, "", b"x", 1, 0, True, 1.5, ["x"], ("x",), {"x": "y"}, Text("x")]
BAD_ARGV = [None, "cargo test --lib", [], [""], ["cargo", ""], ["cargo", None], ["cargo", 1], ["cargo", b"test"],
            [["cargo"]], ("cargo", "test", "--lib"), Argv(["cargo"]), ["cargo", Text("test")], {"cargo": "test"}]
BAD_TIME = [None, 0, -1, True, False, 1.0, float(NOW), float("nan"), float("inf"), str(NOW), [NOW], Number(NOW),
            evidence.MAX_MS + 1]


class Accepts(unittest.TestCase):
    def test_a_fresh_exact_pass_is_reusable(self):
        self.assertIs(reusable(expected(), record(), NOW), True)

    def test_the_window_is_completed_inclusive_and_expiry_exclusive(self):
        self.assertTrue(reusable(expected(), record(completed_ms=NOW), NOW))
        self.assertTrue(reusable(expected(), record(expires_ms=NOW + 1), NOW))
        self.assertTrue(reusable(expected(), record(completed_ms=1, expires_ms=evidence.MAX_MS), evidence.MAX_MS - 1))

    def test_inputs_are_not_changed(self):
        e, r = expected(), record()
        before = copy.deepcopy((e, r))
        reusable(e, r, NOW)
        self.assertEqual((e, r), before)

    def test_key_order_is_immaterial(self):
        self.assertTrue(reusable(dict(reversed(expected().items())), dict(reversed(record().items())), NOW))


class Corruption(unittest.TestCase):
    def test_a_missing_record_or_wrong_container_is_refused(self):
        for bad in [None, [], "", 0, True, list(record().items()), Fields(record()), record().items()]:
            self.assertIs(reusable(expected(), bad, NOW), False, repr(bad))
            self.assertIs(reusable(bad, record(), NOW), False, repr(bad))

    def test_every_missing_field_is_refused(self):
        for key in evidence.RECORD_FIELDS:
            self.assertFalse(reusable(expected(), without(record(), key), NOW), key)
        for key in evidence.EXPECTED_FIELDS:
            self.assertFalse(reusable(without(expected(), key), record(), NOW), key)

    def test_extra_and_unknown_fields_are_refused(self):
        for key, value in [("note", "ok"), ("signature", "trusted"), ("reusable", True), (1, "x"), (None, "x"),
                           (Text("note"), "x"), ("Status", "pass"), ("command ", ["cargo"])]:
            self.assertFalse(reusable(expected(), {**record(), key: value}, NOW), repr(key))
            self.assertFalse(reusable({**expected(), key: value}, record(), NOW), repr(key))
        # The record's own fields are not part of what the caller expects.
        for key in ("status", "completed_ms", "expires_ms"):
            self.assertFalse(reusable({**expected(), key: record()[key]}, record(), NOW), key)
        self.assertFalse(reusable(record(), record(), NOW))

    def test_a_renamed_field_is_refused(self):
        for key in evidence.RECORD_FIELDS:
            r = record()
            r[key + "_"] = r.pop(key)
            self.assertFalse(reusable(expected(), r, NOW), key)

    def test_a_field_name_of_another_type_is_refused(self):
        for key in evidence.RECORD_FIELDS:
            r = record()
            r[Text(key)] = r.pop(key)
            self.assertFalse(reusable(expected(), r, NOW), key)
        for key in evidence.EXPECTED_FIELDS:
            e = expected()
            e[Text(key)] = e.pop(key)
            self.assertFalse(reusable(e, record(), NOW), key)

    def test_malformed_bindings_are_refused_even_when_both_sides_agree(self):
        for key in evidence.BINDINGS:
            for bad in BAD_TEXT:
                self.assertFalse(reusable(expected(**{key: bad}), record(**{key: bad}), NOW), (key, bad))
                self.assertFalse(reusable(expected(), record(**{key: bad}), NOW), (key, bad))
                self.assertFalse(reusable(expected(**{key: bad}), record(), NOW), (key, bad))

    def test_malformed_commands_are_refused_even_when_both_sides_agree(self):
        for bad in BAD_ARGV:
            self.assertFalse(reusable(expected(command=bad), record(command=bad), NOW), repr(bad))
            self.assertFalse(reusable(expected(), record(command=bad), NOW), repr(bad))
            self.assertFalse(reusable(expected(command=bad), record(), NOW), repr(bad))

    def test_only_an_exact_pass_counts(self):
        for bad in ["passed", "PASS", "Pass", "pass ", " pass", "pass\n", "fail", "failed", "error", "timed_out",
                    "interrupted", "unknown", "", None, True, 1, b"pass", ["pass"], Text("pass")]:
            self.assertFalse(reusable(expected(), record(status=bad), NOW), repr(bad))

    def test_malformed_times_are_refused(self):
        for bad in BAD_TIME:
            self.assertFalse(reusable(expected(), record(completed_ms=bad), NOW), repr(bad))
            self.assertFalse(reusable(expected(), record(expires_ms=bad), NOW), repr(bad))

    def test_it_never_raises_on_hostile_values(self):
        class Hostile:
            def __eq__(self, other):
                raise RuntimeError("compared")

            def __hash__(self):
                raise RuntimeError("hashed")

            def __bool__(self):
                raise RuntimeError("truth")

        h = Hostile()
        for key in evidence.RECORD_FIELDS:
            self.assertFalse(reusable(expected(), record(**{key: h}), NOW), key)
        for key in evidence.EXPECTED_FIELDS:
            self.assertFalse(reusable(expected(**{key: h}), record(), NOW), key)
        self.assertFalse(reusable(expected(), record(command=["cargo", h]), NOW))
        self.assertFalse(reusable(h, record(), NOW))
        self.assertFalse(reusable(expected(), h, NOW))
        self.assertFalse(reusable(expected(), record(), h))


class Substitution(unittest.TestCase):
    def test_any_other_value_in_a_binding_is_refused(self):
        for key in evidence.BINDINGS:
            value = expected()[key]
            for other in ["other", value + " ", " " + value, value.upper(), value[:-1], value + "\x00", value + "\n"]:
                if other == value:
                    continue
                self.assertFalse(reusable(expected(), record(**{key: other}), NOW), (key, other))
                self.assertFalse(reusable(expected(**{key: other}), record(), NOW), (key, other))

    def test_any_other_command_is_refused(self):
        for other in [["cargo", "test"], ["cargo", "test", "--lib", "--release"], ["cargo", "--lib", "test"],
                      ["cargo test --lib"], ["cargo", "test", "--lib "], ["Cargo", "test", "--lib"],
                      ["cargo", "test", "--lib", "--", "--ignored"], ["true"]]:
            self.assertFalse(reusable(expected(), record(command=other), NOW), other)
            self.assertFalse(reusable(expected(command=other), record(), NOW), other)

    def test_a_record_for_another_run_is_refused_field_by_field(self):
        other = record(recipe="npm-check", revision="f" * 40, tree="e" * 40, toolchain="v22.1.0\n",
                       environment="linux-aarch64/image-b", policy="policy-8", run_id="vffffffffffff",
                       command=["npm", "run", "check"])
        self.assertTrue(reusable(without(without(without(other, "status"), "completed_ms"), "expires_ms"), other, NOW))
        for key in ("recipe", "revision", "tree", "toolchain", "environment", "policy", "run_id", "command"):
            self.assertFalse(reusable(expected(), record(**{key: other[key]}), NOW), key)
        self.assertFalse(reusable(expected(), other, NOW))

    def test_swapped_roles_are_refused(self):
        self.assertFalse(reusable(expected(), record(producer="reviewer-b", reviewer="worker-a"), NOW))

    def test_a_council_run_row_is_not_converted(self):
        # The shape of src-tauri/src/verify Record: joined command, state "passed", no producer or expiry.
        row = {"id": "v0123456789ab", "key": "0" * 64, "project_id": "p", "thread_id": "t",
               "command": "cargo test --lib", "dir": "src-tauri", "tree": expected()["tree"], "source": "worktree",
               "lane": "heavy", "state": "passed", "exit_code": 0, "queued_ms": NOW - 3, "started_ms": NOW - 2,
               "finished_ms": NOW - 1, "log_path": "x.log", "reusable": True, "note": None}
        self.assertFalse(reusable(expected(), row, NOW))
        self.assertFalse(reusable(expected(), record(status="passed"), NOW))
        self.assertFalse(reusable(expected(command="cargo test --lib"), record(command="cargo test --lib"), NOW))


class Stale(unittest.TestCase):
    def test_an_expired_record_is_refused(self):
        for expires in [NOW, NOW - 1, NOW - 59_999]:
            self.assertFalse(reusable(expected(), record(expires_ms=expires), NOW), expires)
        self.assertFalse(reusable(expected(), record(), NOW + 60_000))
        self.assertFalse(reusable(expected(), record(), evidence.MAX_MS))

    def test_a_record_from_the_future_is_refused(self):
        for completed in [NOW + 1, NOW + 59_999]:
            self.assertFalse(reusable(expected(), record(completed_ms=completed), NOW), completed)
        self.assertFalse(reusable(expected(), record(), NOW - 60_001))
        self.assertFalse(reusable(expected(), record(), 1))

    def test_an_expiry_not_after_completion_is_refused(self):
        self.assertFalse(reusable(expected(), record(completed_ms=NOW, expires_ms=NOW), NOW))
        self.assertFalse(reusable(expected(), record(completed_ms=NOW - 1, expires_ms=NOW - 2), NOW))
        self.assertFalse(reusable(expected(), record(completed_ms=NOW + 5, expires_ms=NOW + 1), NOW))

    def test_an_invalid_clock_is_refused(self):
        for bad in BAD_TIME:
            self.assertFalse(reusable(expected(), record(), bad), repr(bad))


class SelfApproval(unittest.TestCase):
    def test_the_same_producer_and_reviewer_is_refused(self):
        for who in ["worker-a", "reviewer-b"]:
            self.assertFalse(reusable(expected(producer=who, reviewer=who), record(producer=who, reviewer=who), NOW))

    def test_respellings_of_one_party_are_refused(self):
        for reviewer in ["Worker-A", "WORKER-A", " worker-a", "worker-a ", "worker-a\n", "\tWorker-a "]:
            self.assertFalse(
                reusable(expected(reviewer=reviewer), record(reviewer=reviewer), NOW), repr(reviewer))
            self.assertFalse(
                reusable(expected(producer=reviewer, reviewer="worker-a"), record(producer=reviewer, reviewer="worker-a"), NOW),
                repr(reviewer))

    def test_a_record_cannot_name_its_own_reviewer(self):
        # The expected reviewer is established by the caller; the record's claim never replaces it.
        self.assertFalse(reusable(expected(), record(reviewer="worker-a"), NOW))
        self.assertFalse(reusable(expected(), record(reviewer="reviewer-c"), NOW))
        self.assertFalse(reusable(expected(), record(producer="worker-c"), NOW))

    def test_expectations_copied_from_the_record_still_need_two_parties(self):
        claimed = record(producer="worker-a", reviewer="worker-a")
        echoed = {k: claimed[k] for k in evidence.EXPECTED_FIELDS}
        self.assertFalse(reusable(echoed, claimed, NOW))


class Isolation(unittest.TestCase):
    def test_the_module_imports_nothing_and_touches_nothing(self):
        source = Path(evidence.__file__).read_text(encoding="utf-8")
        tree = ast.parse(source)
        self.assertEqual([n for n in ast.walk(tree) if isinstance(n, (ast.Import, ast.ImportFrom))], [])
        names = {n.id for n in ast.walk(tree) if isinstance(n, ast.Name)}
        self.assertEqual(names & {"open", "eval", "exec", "compile", "__import__", "input", "print", "globals"}, set())
        self.assertEqual([n for n in ast.walk(tree) if isinstance(n, (ast.Global, ast.Nonlocal))], [])

    def test_no_result_is_remembered_between_calls(self):
        self.assertTrue(reusable(expected(), record(), NOW))
        self.assertFalse(reusable(expected(), record(), NOW + 60_000))
        self.assertFalse(reusable(expected(), None, NOW))
        self.assertTrue(reusable(expected(), record(), NOW))


if __name__ == "__main__":
    unittest.main()
