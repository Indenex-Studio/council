"""Corruption, substitution, stale reuse and self-approval against tiny in-memory fixtures."""
import ast
import copy
import io
from pathlib import Path
import sys
import types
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
# Strings no identifier may be, even when both sides agree on them.
BAD_TOKEN = [" ", "  ", "\n", "\t", "\r\n", "\x00", "a b", "a\tb", "a\nb", " a", "a ", "a\n", "\na", "a\x00", "\x00a",
             "a\x7f", "a\x1b[0m", "a\u00a0b", "a\u2028b", "a\u200bb", "caf\u00e9", "\ud800", "x" * 257,
             "unknown", "Unknown", "UNKNOWN", "none", "None", "null", "nil", "undefined", "unset", "unspecified",
             "missing", "default", "any", "n/a", "N/A", "na", "tbd", "TODO", "placeholder", "-", "?", "*",
             "0", "00", "0" * 40, "0" * 64]
BAD_TOOLCHAIN = [" ", "\n", "\n\n", " \n\t", "\x00", "rustc 1.90.0\x00", "rustc 1.90.0\r\n", "rustc\t1.90.0",
                 "rustc 1.90.0\x1b[0m\n", "rustc\u20281.90.0", "unknown", "unknown\n", " Unknown \n", "none", "n/a\n",
                 "0", "0\n", "x" * 4097]
BAD_ARGV = [None, "cargo test --lib", [], [""], ["cargo", ""], ["cargo", None], ["cargo", 1], ["cargo", b"test"],
            [["cargo"]], ("cargo", "test", "--lib"), Argv(["cargo"]), ["cargo", Text("test")], {"cargo": "test"}]
BAD_ARG = ["\x00", "cargo\x00", "te\x00st", "--lib\x00--ignored", "a\nb", "a\rb", "a\tb", "test\n", " ", "\t", "\n",
           "a\x7fb", "a\x1b[0m", "a\u2028b", "a\u200bb", "\ud800", "x" * 4097]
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


class Malformed(unittest.TestCase):
    """Values that are refused on their own, so two inputs agreeing on them changes nothing."""

    def both(self, **changes):
        return reusable(expected(**changes), record(**changes), NOW)

    def test_the_reviewed_cases_are_refused(self):
        self.assertFalse(self.both(producer=" ", reviewer="  "))
        self.assertFalse(self.both(producer=" "))
        self.assertFalse(self.both(reviewer="\t"))
        self.assertFalse(self.both(run_id="\n"))
        self.assertFalse(self.both(environment="unknown"))
        self.assertFalse(self.both(command=["cargo", "test\x00", "--lib"]))
        self.assertFalse(self.both(command=["cargo\x00"]))

    def test_identifiers_are_printable_ascii_without_whitespace_or_placeholders(self):
        for key in evidence.TOKENS:
            for bad in BAD_TOKEN:
                self.assertFalse(self.both(**{key: bad}), (key, bad))
                self.assertFalse(reusable(expected(), record(**{key: bad}), NOW), (key, bad))
                self.assertFalse(reusable(expected(**{key: bad}), record(), NOW), (key, bad))

    def test_ordinary_identifiers_are_accepted(self):
        for key in evidence.TOKENS:
            for good in ["x", "x" * 256, "sha256:" + "0" * 63 + "1", "0" * 39 + "1", "linux-x86_64/image-a",
                         "unknown-linux-gnu", "not-none", "a.b_c~d!e", "10", "v0"]:
                self.assertTrue(self.both(**{key: good}), (key, good))

    def test_multiline_toolchain_output_is_accepted(self):
        for good in ["rustc 1.90.0 (1159e78c4 2025-09-14)\nbinary: rustc\ncommit-date: 2025-09-14\n"
                     "host: x86_64-unknown-linux-gnu\nrelease: 1.90.0\nLLVM version: 20.1.8\n",
                     "v22.1.0\n", "v22.1.0", "\nPython 3.13.18\n", "go version go1.23 linux/amd64",
                     "rustc 1.90.0 \u2014 caf\u00e9\n", "x" * 4096,
                     "rustc 1.90.0\nhost: x86_64-unknown-linux-gnu\n", "node v22 (errors: 0)", "tool 1.0\nnotes: none found\n",
                     "1.0 found", "terror 1.0"]:
            self.assertTrue(self.both(toolchain=good), repr(good))

    def test_blank_placeholder_and_unprintable_toolchains_are_refused(self):
        for bad in BAD_TOOLCHAIN:
            self.assertFalse(self.both(toolchain=bad), repr(bad))
            self.assertFalse(reusable(expected(), record(toolchain=bad), NOW), repr(bad))
            self.assertFalse(reusable(expected(toolchain=bad), record(), NOW), repr(bad))

    def test_unprintable_and_blank_arguments_are_refused_in_any_position(self):
        for bad in BAD_ARG:
            for command in [[bad], [bad, "test"], ["cargo", bad], ["cargo", bad, "--lib"], ["cargo", "test", bad]]:
                self.assertFalse(self.both(command=command), repr(command))

    def test_ordinary_arguments_are_accepted(self):
        for command in [["true"], ["cargo", "test", "--lib", "--", "--ignored"], ["npm", "run", "check"],
                        ["cargo", "test", "--features", "a b"], ["python3", "-m", "pytest", "tests/\u0442\u0435\u0441\u0442.py"],
                        ["cargo", "test", "unknown"], ["x" * 4096], ["a"] * 256]:
            self.assertTrue(self.both(command=command), repr(command)[:60])

    def test_no_placeholder_is_a_program_to_run(self):
        tokens = sorted(evidence.PLACEHOLDERS)
        self.assertEqual(len(tokens), 19)
        for token in tokens:
            for program in [token, token.upper(), token.title(), " " + token, token + " ", "  " + token.upper() + "  "]:
                for command in [[program], [program, "test"], [program, "test", "--lib"], [program, "cargo", "test"]]:
                    self.assertIs(self.both(command=command), False, repr(command))
                    self.assertIs(reusable(expected(), record(command=command), NOW), False, repr(command))
                    self.assertIs(reusable(expected(command=command), record(), NOW), False, repr(command))
        for program in ["0", "00", "0" * 40, " 0 "]:
            self.assertIs(self.both(command=[program, "test"]), False, program)

    def test_placeholders_stay_valid_as_later_arguments(self):
        self.assertIs(self.both(command=["cargo", "test", "unknown"]), True)
        for token in sorted(evidence.PLACEHOLDERS):
            for command in [["cargo", token], ["cargo", "test", token], ["cargo", token, "--lib"],
                            ["cargo", token.upper(), " " + token + " "], ["cargo", token, token]]:
                self.assertIs(self.both(command=command), True, repr(command))
            # A program whose name only contains the word is a name like any other.
            for program in [token + "-tool", "./" + token, "x" + token, token + "2", token + ".sh", "bin/" + token]:
                self.assertIs(self.both(command=[program, "test"]), True, program)
        for command in [["cargo", "0"], ["cargo", "test", "-j", "0"], ["0x", "test"], ["10"], ["true"]]:
            self.assertIs(self.both(command=command), True, repr(command))

    def test_a_malformed_program_fails_closed(self):
        for command in [[], [None], [None, "unknown"], [1, "test"], [b"cargo", "test"], [Text("cargo"), "test"],
                        [Text("unknown")], [["cargo"], "test"], ("unknown",), ("cargo", "test"), "unknown", "cargo",
                        Argv(["cargo", "test"]), ["", "test"], [" ", "test"], ["\x00", "test"], ["unknown\x00"],
                        ["unknown\n"], ["cargo\n", "test"], {"unknown": "test"}, None]:
            self.assertIs(self.both(command=command), False, repr(command))
            self.assertIs(reusable(expected(), record(command=command), NOW), False, repr(command))
            self.assertIs(reusable(expected(command=command), record(), NOW), False, repr(command))

    def test_oversized_commands_are_refused(self):
        self.assertFalse(self.both(command=["a"] * 257))
        self.assertFalse(self.both(command=["cargo", "x" * 4097]))


    def test_a_toolchain_that_could_not_be_probed_is_refused(self):
        # src-tauri/src/verify/mod.rs writes "<program> unavailable" for each program in toolchain_probe.
        council = ["rustc unavailable", "node unavailable", "python3 unavailable", "go unavailable"]
        others = ["cargo unavailable", "unavailable", "Unavailable", "RUSTC UNAVAILABLE", "rustc unavailable\n",
                  " rustc unavailable ", "\nrustc unavailable\n", "rustc  unavailable", "toolchain is unavailable",
                  "rustc 1.90.0\nnode unavailable\n", "node unavailable\nrustc 1.90.0\n",
                  "rustc 1.90.0\nunknown\n", "none\nrustc 1.90.0", "rustc 1.90.0\n n/a \n",
                  "sh: 1: rustc: not found", "bash: node: command not found\n", "rustc: No such file or directory",
                  "error: rustup could not choose a version of rustc to run\n", "Error: no toolchain",
                  "fatal: not a toolchain", "rustc 1.90.0\nerror: component missing\n",
                  "error: toolchain 'stable' is not installed", "toolchain 'stable' is not installed\n"]
        for bad in council + others:
            self.assertFalse(self.both(toolchain=bad), repr(bad))
            self.assertFalse(reusable(expected(), record(toolchain=bad), NOW), repr(bad))
            self.assertFalse(reusable(expected(toolchain=bad), record(), NOW), repr(bad))
        for key in evidence.TOKENS:
            self.assertFalse(self.both(**{key: "unavailable"}), key)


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


# One edit each to evidence.py: a guard removed or loosened. Every one must fail some test above.
MUTANTS = [
    ("and 0 < len(value) <= MAX_TOKEN", "and 0 < len(value)"),
    ('and all("!" <= c <= "~" for c in value)', 'and all(" " <= c <= "~" for c in value)'),
    ('and all("!" <= c <= "~" for c in value)', 'and all("!" <= c for c in value)'),
    ('and all("!" <= c <= "~" for c in value)', "and value.isprintable()"),
    ('        and all("!" <= c <= "~" for c in value)\n        and not _placeholder(value)', '        and all("!" <= c <= "~" for c in value)'),
    ("type(value) is str\n        and 0 < len", "isinstance(value, str)\n        and 0 < len"),
    ("type(value) is str\n        and len(value) <= MAX_TOOLCHAIN", "isinstance(value, str)\n        and len(value) <= MAX_TOOLCHAIN"),
    ("        and len(value) <= MAX_TOOLCHAIN\n", ""),
    ('        and value.strip() != ""\n        and value.replace', "        and value.replace"),
    ('and value.replace("\\n", "").isprintable()', 'and "\\x00" not in value'),
    ('and value.replace("\\n", "").isprintable()', 'and value.replace("\\n", "").replace("\\t", "").isprintable()'),
    ('and value.replace("\\n", "").isprintable()', "and value.isprintable()"),
    ('        and value.replace("\\n", "").isprintable()\n        and not any(_placeholder(line) or _failed_probe(line) for line in value.split("\\n"))', '        and value.replace("\\n", "").isprintable()'),
    ("any(_placeholder(line) or _failed_probe(line) for line", "any(_failed_probe(line) for line"),
    ("any(_placeholder(line) or _failed_probe(line) for line", "any(_placeholder(line) for line"),
    ('for line in value.split("\\n"))', "for line in [value])"),
    ("words = line.strip().casefold()", "words = line.strip()"),
    ("words = line.strip().casefold()", "words = line.casefold()"),
    ("return words.endswith(FAILED_PROBE_ENDINGS) or words.startswith(FAILED_PROBE_STARTS)", "return words.endswith(FAILED_PROBE_ENDINGS)"),
    ("return words.endswith(FAILED_PROBE_ENDINGS) or words.startswith(FAILED_PROBE_STARTS)", "return words.startswith(FAILED_PROBE_STARTS)"),
    ("return words.endswith(FAILED_PROBE_ENDINGS) or words.startswith(FAILED_PROBE_STARTS)", "return words in FAILED_PROBE_ENDINGS or words.startswith(FAILED_PROBE_STARTS)"),
    ('FAILED_PROBE_ENDINGS = ("unavailable", ', "FAILED_PROBE_ENDINGS = ("),
    ('"not found", "no such', '"no such'),
    ('"no such file or directory", ', ""),
    (', "not installed")', ")"),
    ('FAILED_PROBE_STARTS = ("error", "fatal")', 'FAILED_PROBE_STARTS = ("fatal",)'),
    ('FAILED_PROBE_STARTS = ("error", "fatal")', 'FAILED_PROBE_STARTS = ("error",)'),
    ('"placeholder", "unavailable", "-"', '"placeholder", "-"'),
    ("word = value.strip().casefold()", "word = value.casefold()"),
    ("word = value.strip().casefold()", "word = value.strip()"),
    (' or (word != "" and word.strip("0") == "")', ""),
    ("return word in PLACEHOLDERS or (word", "return (word"),
    ('    "unknown", "none",', '    "none",'),
    ("return type(value) is str and len(value) <= MAX_ARG and", "return isinstance(value, str) and len(value) <= MAX_ARG and"),
    ("len(value) <= MAX_ARG and ", ""),
    ('value.strip() != "" and value.isprintable()', "value.isprintable()"),
    ('value.strip() != "" and value.isprintable()', 'value.strip() != ""'),
    ('value.strip() != "" and value.isprintable()', 'value.strip() != "" and "\\x00" not in value and "\\n" not in value'),
    ("type(value) is int and 0 < value <= MAX_MS", "isinstance(value, int) and 0 < value <= MAX_MS"),
    ("type(value) is int and 0 < value <= MAX_MS", "type(value) is int and 0 < value"),
    ("type(value) is int and 0 < value <= MAX_MS", "type(value) is int and value <= MAX_MS"),
    ("type(value) is list\n        and 0 < len(value) <= MAX_ARGS", "isinstance(value, list)\n        and 0 < len(value) <= MAX_ARGS"),
    ("        and 0 < len(value) <= MAX_ARGS\n", "        and len(value) <= MAX_ARGS\n"),
    ("        and 0 < len(value) <= MAX_ARGS\n", "        and 0 < len(value)\n"),
    ("        and all(_arg(a) for a in value)\n        and not _placeholder(value[0])", "        and all(_arg(a) for a in value)"),
    ("and not _placeholder(value[0])", "and not any(_placeholder(a) for a in value)"),
    ("and not _placeholder(value[0])", "and not _placeholder(value[-1])"),
    ("and not _placeholder(value[0])", "and value[0] not in PLACEHOLDERS"),
    ("and not _placeholder(value[0])", "and value[0].casefold() not in PLACEHOLDERS"),
    ("and not _placeholder(value[0])", "and value[0].strip() not in PLACEHOLDERS"),
    ("        and all(_arg(a) for a in value)\n        and not _placeholder", "        and not _placeholder"),
    ("type(fields) is not dict or len(fields) != len(wanted)", "not isinstance(fields, dict) or len(fields) != len(wanted)"),
    ("type(fields) is not dict or len(fields) != len(wanted)", "type(fields) is not dict"),
    ("type(k) is str and k in wanted", "k in wanted"),
    ("all(_token(fields[k]) for k in TOKENS) and ", ""),
    ('_toolchain(fields["toolchain"]) and ', ""),
    (' and _argv(fields["command"])', ""),
    ("    if not _time(now_ms):\n        return False\n", ""),
    ("not _well_formed(expected, EXPECTED_FIELDS) or not _well_formed(record, RECORD_FIELDS)", "not _well_formed(record, RECORD_FIELDS)"),
    ('    if _same_party(expected["producer"], expected["reviewer"]):\n        return False\n', ""),
    ("return a.casefold() == b.casefold()", "return a == b"),
    ("for k in BINDINGS):\n        return False\n    if record", "for k in ()):\n        return False\n    if record"),
    ('    if record["command"] != expected["command"]:\n        return False\n', ""),
    ('record["status"] != "pass"', 'not record["status"].startswith("pass")'),
    ('type(record["status"]) is not str or ', ""),
    ("completed <= now_ms < expires and completed < expires", "completed <= now_ms <= expires and completed < expires"),
    ("completed <= now_ms < expires and completed < expires", "now_ms < expires and completed < expires"),
    ("completed <= now_ms < expires and completed < expires", "completed <= now_ms and completed < expires"),
    ("if not _time(completed) or not _time(expires)", "if not _time(completed)"),
    ("if not _time(completed) or not _time(expires)", "if not _time(expires)"),
] + [(f'"{name}", ', "") for name in evidence.BINDINGS[:-1]] + [('"reviewer", "run_id")', '"reviewer")')]

CASES = (Accepts, Corruption, Malformed, Substitution, Stale, SelfApproval)


class Mutation(unittest.TestCase):
    """Run the cases above against each edited copy of evidence.py, in memory."""

    def run_cases(self, module):
        mine = sys.modules[__name__]
        kept = (mine.evidence, mine.reusable)
        mine.evidence, mine.reusable = module, module.reusable
        try:
            suite = unittest.TestSuite(unittest.TestLoader().loadTestsFromTestCase(c) for c in CASES)
            return unittest.TextTestRunner(stream=io.StringIO(), verbosity=0).run(suite)
        finally:
            mine.evidence, mine.reusable = kept

    def load(self, source):
        module = types.ModuleType("evidence_mutant")
        exec(compile(source, "evidence_mutant.py", "exec"), module.__dict__)
        return module

    def test_the_unedited_source_passes_this_way(self):
        source = Path(evidence.__file__).read_text(encoding="utf-8")
        result = self.run_cases(self.load(source))
        self.assertTrue(result.wasSuccessful())
        self.assertEqual(result.testsRun, 39)

    def test_every_edit_is_caught(self):
        source = Path(evidence.__file__).read_text(encoding="utf-8")
        self.assertEqual(len(MUTANTS), len(set(MUTANTS)))
        survived = []
        for old, new in MUTANTS:
            self.assertEqual(source.count(old), 1, old)
            if self.run_cases(self.load(source.replace(old, new))).wasSuccessful():
                survived.append((old, new))
        self.assertEqual(survived, [])


if __name__ == "__main__":
    unittest.main()
