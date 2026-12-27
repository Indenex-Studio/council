#!/usr/bin/env python3
"""Does the pilot run the checks its selector says it runs?

Opt-in and observation-only. Nothing in Council, CI or a release imports this
module, and it imports no sibling. It runs no command, installs nothing and
writes no file. It can only add recipes to the set that must run fresh; no
answer from it approves, skips or reuses anything.

The problem it answers
----------------------
``inputs.py`` decides which recipes a change affects from what it believes each
recipe runs (its docstring: the *declared* coverage). ``run.py`` runs the
commands in its ``RECIPES`` table (the *actual* commands). When the two differ,
"this change doesn't affect recipe X" is a statement about a different check
than the one whose result would be reused. This module derives an identity for
every command from what would really be executed and compares it with the
declaration.

Command identity
----------------
One step is: the ordered argument list, the folder it runs in (relative to the
checkout), the build profile, and the package scripts of that folder:

The commands understood are an explicit, small grammar. Anything outside it is
ambiguous; nothing is guessed:

- ``npm test`` and ``npm run <name> [-- words]`` (also ``t``, ``tst``,
  ``run-script``). They resolve to the script text in the ``package.json`` of
  the step's folder, with its ``pre``/``post`` hooks. The *effective* command
  is the script's words plus anything after ``--``. Script and hooks must be
  plain words that run ``vite``, ``vitest``, ``svelte-check``, ``tsc`` or
  ``node <file>``.
- ``npx <tool> ...`` and ``<tool> ...`` for those four tools, never another
  launcher. ``--mode`` (and Vite's ``-m``) is the profile.
- ``cargo test|build|check|clippy|metadata [options] [-- ...]``. ``--release``,
  ``-r`` and ``--profile`` before ``--`` set the profile, otherwise ``dev``
  (none for ``metadata``). Words after ``--`` belong to the program cargo
  runs and are never read as cargo's.
- ``python3 [-E -s -B -I] -m unittest ...``.
- Tool probes are ``<program> --version`` (or ``-V``, ``-vV``, ``-v``) only.
  The identity makes no claim about the folder a probe runs in.
- A preflight is a step in the entry's folder, and only when every step of the
  recipe runs there too.
- Programs are given by name, not by path. Table entries hold commands and the
  listed plain values (timeout, needs, evidence patterns); any other key is
  not understood.
- Every step also carries a digest of the *whole* scripts table of its folder,
  so any change to that folder's scripts changes the identity.

A recipe's identity is its steps, its preflight and its tool probes (each
as above), the other values of its table entry, and the fixed environment. ``fingerprint`` is a SHA-256 over all of it.

Verdicts
--------
Per recipe: ``match`` (declared steps and actual steps have identical argument
lists, folders and profiles, in order; ``npm t`` is not ``npm test``),
``mismatch`` (they differ; ``reasons`` say how), or ``ambiguous`` (an identity
could not be established). Mismatch and ambiguity both require a fresh run. If
the declaration and the table don't even name the same recipes, every recipe
requires a fresh run.

A fresh run does not repair a mismatch: a declared step that the driver never
runs (``declared_steps_not_run_as_declared``) stays unverified until the
declaration or the table is corrected.

Integration (for the driver; this module edits nothing)
--------------------------------------------------------
- ``check_live(table, inputs_doc, repo_root, env)`` is the entry for the
  driver: the table it is about to execute (``Pilot.table``), the selector
  module's ``__doc__``, the checkout whose ``package.json`` files npm will
  read, and the environment it will run with, at the moment it runs. ``check``
  is the same with the declaration and scripts already in hand. Only these
  reports (``basis: live_table``) can clear a recipe.
- ``check_checkout(pilot_dir, repo_root)`` is an offline audit: it reads
  ``inputs.py``'s docstring, ``run.py``'s ``RECIPES`` and ``FIXED_ENV`` (parsed
  as literals, never imported or executed) and the ``package.json`` files. A
  source file cannot prove what finally runs, so its report (``basis:
  static_source``) finds mismatches but clears nothing: every recipe requires
  a fresh run. It also refuses the literals outright when the file itself
  shows they can change after they are defined (a second binding,
  ``RECIPES[...]``, a method call, an alias, a write to an ``argv``).
- ``must_run(affected, report, known)`` returns ``affected`` plus every recipe
  the report does not clear. It never returns less than ``affected``, and
  returns all of ``known`` for anything it does not recognise: a static
  report, a selector answer that is not a ``set`` or ``frozenset`` (the
  driver's rule), a report that contradicts itself, or one whose entries are
  about other recipes or carry a fingerprint that is not their identity's.
- ``check(..., pinned={recipe: fingerprint})`` also requires a fresh run when a
  recipe's fingerprint differs from the one a record was made with.

Limits
------
- The declaration is prose. ``declared_from_doc`` reads only the "Recipe IDs"
  list in the shape ``inputs.py`` uses today and treats anything else as
  ambiguous. In parentheses it understands a profile, a tool name and a
  ``CI's "..."`` label; any other remark is a requirement it can't check, and
  ambiguous. A caller with a structured declaration should pass that instead.
- The offline audit sees one file. It cannot see a table handed to ``Pilot``
  by a caller, a change made to the driver's own deep copy at run time, or
  another module that changes ``run.RECIPES``; that is why it clears nothing.
- A live report describes the table it was given. That the driver executes
  exactly that table, unchanged, is the driver's to guarantee.
- It does not see what a tool does with its arguments or which files it reads
  (configuration, source, another folder's manifest); those are the tree's and
  the toolchain's part of a record. Only the environment variables named in
  this file are judged.
- Comparison is exact. Flags that happen to be harmless (an explicit default)
  still count as drift.
"""
from __future__ import annotations

import argparse
import ast
import hashlib
import json
import re
import sys
from pathlib import Path

SCHEMA = "council-pilot-recipe-contract-v3"
MATCH, MISMATCH, AMBIGUOUS = "match", "mismatch", "ambiguous"
LIVE, STATIC = "live_table", "static_source"

_ID = re.compile(r"[a-z][a-z0-9_]*\Z")
_SEGMENT = re.compile(r"[A-Za-z0-9_@.][A-Za-z0-9._@-]*\Z")
_HEX = re.compile(r"[0-9a-f]{64}\Z")
_SHELL = frozenset("&|;<>$`(){}[]*?~#!\\\"'\n\r\t=")
# The whole supported grammar. A command outside it is ambiguous, never guessed.
_BARE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._+-]*\Z")          # a program by name, not by path
_CARGO = {"test": "dev", "build": "dev", "check": "dev", "clippy": "dev", "metadata": None}
_CARGO_REFUSED = ("--config", "--manifest-path", "-Z", "-C")  # change the project or its profiles
_NODE_TOOLS = frozenset({"vite", "vitest", "svelte-check", "tsc"})  # what npx and package scripts may run
_PROBES = frozenset({"cargo", "rustc", "node", "npm", "npx", "python3"})
_PROBE_FLAGS = frozenset({"--version", "-V", "-vV", "-v"})
_CARGO_ENV_OK = frozenset({"CARGO_NET_OFFLINE", "CARGO_TARGET_DIR", "CARGO_HOME", "CARGO_TERM_COLOR"})
_NPM_ENV_OK = frozenset({"npm_config_offline", "npm_config_update_notifier", "npm_config_fund"})
# Values of a table entry that are not commands. Anything else in an entry is not understood.
_OTHER_KEYS = frozenset({"timeout_s", "preflight_missing", "needs", "pass_evidence", "fail_evidence",
                         "inconclusive_evidence"})
_NOTES = ("profile", "tool", "scripts")
_TABLE_KEYS = frozenset({"dir", "argv", "steps", "preflight", "tools"})
_DECLARED_KEYS = frozenset({"dir", "argv", "steps", *_NOTES})


class Ambiguous(ValueError):
    """An identity or a declaration could not be established."""


def _digest(value) -> str:
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def _argv(value) -> list[str]:
    if type(value) not in (list, tuple) or not value:
        raise Ambiguous("command_not_an_argument_list")
    for word in value:
        if type(word) is not str or not word or "\0" in word or "\n" in word:
            raise Ambiguous("command_not_an_argument_list")
    return list(value)


def _cwd(value) -> str:
    if type(value) is not str:
        raise Ambiguous("folder_not_text")
    if value in ("", "."):
        return ""
    parts = value.split("/")
    if any(not _SEGMENT.match(p) or p in (".", "..") for p in parts):
        raise Ambiguous("folder_not_inside_checkout")
    return value


def _words(text, what: str) -> list[str]:
    """A command written as plain words. Shell syntax or quoting is not interpreted."""
    if type(text) is not str or not text.strip() or not _SHELL.isdisjoint(text):
        raise Ambiguous(f"{what}_not_plain_words")
    return text.split()


def _scripts_table(scripts_by_dir, cwd: str):
    """The scripts of a folder's package.json; None when the folder has none known."""
    if scripts_by_dir is None:
        return None
    if type(scripts_by_dir) is not dict:
        raise Ambiguous("package_scripts_not_understood")
    table = scripts_by_dir.get(cwd)
    if table is None:
        return None
    if type(table) is not dict or not all(type(k) is str and type(v) is str for k, v in table.items()):
        raise Ambiguous("package_scripts_not_understood")
    return table


def _short_cluster(word: str) -> bool:
    return len(word) > 2 and word[0] == "-" and word[1] != "-"


def _one(found: list) -> str | None:
    if len(found) > 1 or (found and (not found[0] or found[0].startswith("-"))):
        raise Ambiguous("profile_given_more_than_once_or_without_value")
    return found[0] if found else None


def _cargo(rest: list[str], env: dict) -> str | None:
    """``cargo <subcommand> [options] [-- arguments of the built program]``."""
    for key in env:
        if (key.startswith("CARGO_") and key not in _CARGO_ENV_OK) or key.startswith(("RUSTFLAGS", "RUSTC", "RUSTDOC")):
            raise Ambiguous("environment_changes_cargo_profile")
    if not rest or rest[0] not in _CARGO:
        raise Ambiguous("cargo_subcommand_not_in_grammar")
    options = rest[1:rest.index("--")] if "--" in rest else rest[1:]  # after "--" nothing is cargo's
    found, skip = [], False
    for i, word in enumerate(options):
        if skip:
            skip = False
        elif word in ("--release", "-r"):
            found.append("release")
        elif word == "--profile":
            found.append(options[i + 1] if i + 1 < len(options) else "")
            skip = True
        elif word.startswith("--profile="):
            found.append(word.split("=", 1)[1])
        elif word.startswith(_CARGO_REFUSED) or word.startswith("+") or _short_cluster(word):
            raise Ambiguous("cargo_option_not_in_grammar")
    return _one(found) or _CARGO[rest[0]]


def _python(rest: list[str], env: dict) -> None:
    """``python3 [-E -s -B -I] -m unittest ...``."""
    i = 0
    while i < len(rest) and re.fullmatch(r"-[EsBI]+", rest[i]):
        i += 1
    if rest[i:i + 2] != ["-m", "unittest"]:
        raise Ambiguous("python_command_not_in_grammar")
    if not any("E" in w or "I" in w for w in rest[:i]) and any(k.startswith("PYTHON") for k in env):
        raise Ambiguous("environment_changes_python_behaviour")


def _node_tool(program: str, rest: list[str]) -> str | None:
    """``vite|vitest|svelte-check|tsc [words and options]``; the mode is the profile."""
    found, skip = [], False
    for i, word in enumerate(rest):
        if skip:
            skip = False
        elif word == "--mode" or (word == "-m" and program == "vite"):
            found.append(rest[i + 1] if i + 1 < len(rest) else "")
            skip = True
        elif word.startswith("--mode="):
            found.append(word.split("=", 1)[1])
        elif word in ("--", "-m") or _short_cluster(word):
            raise Ambiguous("tool_option_not_in_grammar")
    return _one(found)


def _command(words: list[str], env: dict, in_script: bool) -> str | None:
    """The profile of a command in the supported grammar; ``Ambiguous`` for any other command."""
    program, rest = words[0], words[1:]
    if not _BARE.match(program):
        raise Ambiguous("program_not_given_by_name")
    if program in _NODE_TOOLS or program == "node" or in_script:
        for key in env:
            low = key.lower()
            if (key in ("NODE_ENV", "MODE", "NODE_OPTIONS") or key.startswith(("VITE_", "VITEST"))
                    or (low.startswith("npm_config_") and low not in _NPM_ENV_OK)):
                raise Ambiguous("environment_changes_node_or_npm_behaviour")
    if program in _NODE_TOOLS:
        return _node_tool(program, rest)
    if program == "node":  # a file of the checkout; never an option such as --run or -e
        if not rest or rest[0].startswith("-") or not in_script:
            raise Ambiguous("node_command_not_in_grammar")
        return None
    if in_script:
        raise Ambiguous("package_script_command_not_in_grammar")
    if program == "cargo":
        return _cargo(rest, env)
    if program == "python3":
        return _python(rest, env)
    raise Ambiguous("command_not_in_grammar")


def _step(argv, cwd, scripts_by_dir, env: dict) -> dict:
    """One command of the grammar: ``npm test``, ``npm run <script> [-- words]``,
    ``npx <tool> ...``, a tool by name, ``cargo ...`` or ``python3 ... -m unittest ...``."""
    argv, cwd = _argv(argv), _cwd(cwd)
    table = _scripts_table(scripts_by_dir, cwd)
    scripts, launcher, effective = {}, "direct", list(argv)
    if argv[0] == "npm":
        if argv[1:2] in (["test"], ["t"], ["tst"]):
            name, rest = "test", argv[2:]
        elif argv[1:2] in (["run"], ["run-script"]) and len(argv) > 2 and not argv[2].startswith("-"):
            name, rest = argv[2], argv[3:]
        else:
            raise Ambiguous("npm_form_not_in_grammar")
        if rest and rest[0] != "--":
            raise Ambiguous("npm_options_not_in_grammar")
        if table is None:
            raise Ambiguous("package_scripts_unavailable")
        if name not in table:
            raise Ambiguous(f"package_script_missing:{name}")
        for hook in (f"pre{name}", f"post{name}"):
            if hook in table:  # hooks run too, and must be commands of the grammar themselves
                _command(_words(table[hook], "package_script"), env, True)
                scripts[hook] = table[hook]
        scripts[name] = table[name]
        effective, launcher = _words(table[name], "package_script") + rest[1:], "npm-script"
    elif argv[0] == "npx":
        if len(argv) < 2 or argv[1] not in _NODE_TOOLS:
            raise Ambiguous("npx_form_not_in_grammar")
        effective, launcher = argv[1:], "npx"
    return {"argv": argv, "cwd": cwd, "profile": _command(effective, env, launcher != "direct"),
            "launcher": launcher, "scripts": scripts, "effective": effective,
            "package_scripts_sha256": None if table is None else _digest(table)}


def _probe(argv) -> list[str]:
    """A tool probe: ``<known program> <version flag>`` and nothing else. It runs no script
    wherever the driver runs it, so the identity makes no claim about its folder."""
    argv = _argv(argv)
    if len(argv) != 2 or argv[0] not in _PROBES or argv[1] not in _PROBE_FLAGS:
        raise Ambiguous("tool_probe_not_in_grammar")
    return argv


def _notes(notes: dict) -> dict:
    if "profile" in notes and not (notes["profile"] is None or (type(notes["profile"]) is str and notes["profile"])):
        raise Ambiguous("declared_profile_not_understood")
    if "tool" in notes and not (type(notes["tool"]) is str and notes["tool"]):
        raise Ambiguous("declared_tool_not_understood")
    pins = notes.get("scripts", {})
    if type(pins) is not dict or not all(type(k) is str and type(v) is str for k, v in pins.items()):
        raise Ambiguous("declared_scripts_not_understood")
    return notes


def _spec_steps(spec, declared: bool) -> list[tuple]:
    """(argv, folder, declared notes) for a table entry or a declaration."""
    if type(spec) is not dict or not all(type(k) is str for k in spec):
        raise Ambiguous("recipe_not_described")
    if declared and not set(spec) <= _DECLARED_KEYS:
        raise Ambiguous("declaration_keys_not_understood")
    if not declared and not set(spec).isdisjoint(_NOTES):
        raise Ambiguous("table_entry_keys_not_understood")
    folder = spec.get("dir", "")
    if ("argv" in spec) == ("steps" in spec):
        raise Ambiguous("recipe_needs_argv_or_steps")
    notes = {k: spec[k] for k in _NOTES if k in spec}
    if "argv" in spec:
        return [(spec["argv"], folder, _notes(notes))]
    if notes:
        raise Ambiguous("requirements_must_be_given_per_step")
    if type(spec["steps"]) not in (list, tuple) or not spec["steps"]:
        raise Ambiguous("recipe_has_no_steps")
    out, allowed = [], {"argv", "dir", *(_NOTES if declared else ())}
    for step in spec["steps"]:
        if type(step) is dict:
            if "argv" not in step or not set(step) <= allowed:
                raise Ambiguous("step_not_understood")
            out.append((step["argv"], step.get("dir", folder), _notes({k: step[k] for k in _NOTES if k in step})))
        else:
            out.append((step, folder, {}))
    return out


def _env(env) -> dict:
    if env is None:
        return {}
    if type(env) is not dict or not all(type(k) is str and type(v) is str for k, v in env.items()):
        raise Ambiguous("environment_not_understood")
    return env


def _plain(value) -> bool:
    return value is None or type(value) in (str, int, float, bool)


def _other(spec: dict) -> dict:
    """The values of a table entry that are not commands. Part of the identity."""
    out = {}
    for key, value in spec.items():
        if key in _TABLE_KEYS:
            continue
        if key not in _OTHER_KEYS or not (
                _plain(value) or (type(value) in (list, tuple) and key == "needs" and all(type(v) is str for v in value))):
            raise Ambiguous(f"table_entry_value_not_understood:{key}")
        out[key] = list(value) if type(value) in (list, tuple) else value
    return out


def derive(recipe: str, spec: dict, scripts_by_dir: dict | None = None, env: dict | None = None,
           declared: bool = False) -> dict:
    """The identity of what a recipe would execute. Raises ``Ambiguous`` when it can't be told.

    ``spec`` is a ``run.py`` table entry (``dir``, ``argv``, optional
    ``preflight`` and ``tools``, other plain values) or ``{"dir": ..., "steps":
    [argv, ...]}``. ``scripts_by_dir`` maps a folder ("" is the checkout root)
    to its ``package.json`` scripts. With ``declared`` the entry is a
    declaration and may carry ``profile``, ``tool`` and ``scripts`` requirements.
    """
    if type(recipe) is not str or not _ID.match(recipe):
        raise Ambiguous("recipe_id_not_understood")
    env = _env(env)
    steps = [_step(argv, folder, scripts_by_dir, env) for argv, folder, _ in _spec_steps(spec, declared)]
    folder, preflight, tools = _cwd(spec.get("dir", "")), spec.get("preflight"), spec.get("tools", {})
    if type(tools) is not dict or not all(type(k) is str for k in tools):
        raise Ambiguous("tools_not_understood")
    if preflight is not None and any(step["cwd"] != folder for step in steps):
        raise Ambiguous("preflight_folder_uncertain")  # the entry's folder is not where its steps run
    return {"recipe": recipe, "steps": steps,
            "preflight": _step(preflight, folder, scripts_by_dir, env) if preflight is not None else None,
            "tools": {name: _probe(argv) for name, argv in sorted(tools.items())},
            "other": {} if declared else _other(spec), "env": sorted(env.items())}


def fingerprint(identity: dict) -> str:
    """SHA-256 of an identity from ``derive``."""
    return _digest({"schema": SCHEMA, **{k: identity[k] for k in ("recipe", "steps", "preflight", "tools", "other", "env")}})


# ---- the declaration ------------------------------------------------------

_ENTRY = re.compile(r"- ``([a-z][a-z0-9_]*)``\s+(\S.*)\Z")
_SPAN = re.compile(r"``([^`]+)``")
_NOTE = re.compile(r"\(([^()]*)\)")


def _gap(text: str, step: dict | None) -> str:
    """Applies the notes in parentheses to the step before them; returns the words left over."""
    for note in _NOTE.findall(text):
        if step is None:
            raise Ambiguous("note_before_any_command")
        for clause in (c.strip() for c in note.split(";")):
            profile = re.fullmatch(r"([a-z]+)[ -]profile", clause)
            if re.fullmatch(r"CI's \"[^\"]+\"", clause):
                continue  # the name of the same check in CI: a label, not a requirement
            if profile:
                key, value = "profile", profile.group(1)
            elif re.fullmatch(r"[A-Za-z][A-Za-z0-9._-]*", clause):
                key, value = "tool", clause
            else:  # a requirement this module can't check must not be dropped silently
                raise Ambiguous("declared_requirement_not_understood")
            if key in step:
                raise Ambiguous(f"{key}_declared_twice")
            step[key] = value
    return " ".join(_NOTE.sub(" ", text).split())


def _entry(text: str) -> dict:
    steps, pos = [], 0
    for span in _SPAN.finditer(text):
        joiner = _gap(text[pos:span.start()], steps[-1] if steps else None)
        pos = span.end()
        if (joiner == "" and not steps) or (joiner == "and" and steps):
            steps.append({"argv": _words(span.group(1), "declared_command"), "dir": ""})
        elif joiner == "in" and steps and not steps[-1]["dir"]:
            steps[-1]["dir"] = _cwd(span.group(1)) or "."
        else:
            raise Ambiguous("declaration_wording_not_understood")
    if not steps or _gap(text[pos:], steps[-1]) not in ("", "."):
        raise Ambiguous("declaration_wording_not_understood")
    for step in steps:
        step["dir"] = "" if step["dir"] == "." else step["dir"]
    return {"steps": steps}


def declared_from_doc(doc) -> dict:
    """The "Recipe IDs" list of ``inputs.py``'s docstring as ``{recipe: {"steps": [...]}}``.

    An entry that can't be read becomes ``{"ambiguous": reason}``. No list gives ``{}``.
    """
    if type(doc) is not str:
        return {}
    lines, entries, started = doc.splitlines(), [], False
    for line in lines[next((i + 1 for i, l in enumerate(lines) if l.startswith("Recipe IDs")), len(lines)):]:
        found = _ENTRY.match(line)
        if found:
            entries.append([found.group(1), found.group(2)])
            started = True
        elif started and line[:1] == " " and line.strip():
            entries[-1][1] += " " + line.strip()
        elif started:
            break
    out: dict = {}
    for recipe, text in entries:
        if recipe in out:
            out[recipe] = {"ambiguous": "declared_twice"}
            continue
        try:
            out[recipe] = _entry(text)
        except Ambiguous as problem:
            out[recipe] = {"ambiguous": str(problem)}
    return out


# ---- comparing ------------------------------------------------------------

def _key(step: dict) -> tuple:
    return tuple(step["argv"]), step["cwd"], step["profile"]


def _declared_identity(recipe: str, spec, scripts_by_dir, env) -> tuple[dict, list]:
    if type(spec) is dict and "ambiguous" in spec:
        raise Ambiguous(f"declaration:{spec['ambiguous']}")
    identity = derive(recipe, spec, scripts_by_dir, env, declared=True)
    reasons = []
    for step, (_, _, notes) in zip(identity["steps"], _spec_steps(spec, True)):
        if "profile" in notes and notes["profile"] != step["profile"]:
            raise Ambiguous("declared_profile_contradicts_declared_command")
        if "tool" in notes and notes["tool"] != step["effective"][0]:
            reasons.append({"kind": "script_drift", "declared": step["argv"],
                            "detail": f"declared tool {notes['tool']!r}, resolves to {step['effective'][0]!r}"})
        table = _scripts_table(scripts_by_dir, step["cwd"]) or {}
        for name, text in sorted(notes.get("scripts", {}).items()):
            if table.get(name) != text:
                reasons.append({"kind": "script_drift", "declared": step["argv"],
                                "detail": f"package script {name!r} is not the declared text"})
    return identity, reasons


def _compare(declared: list, actual: list) -> tuple[list, list]:
    """Reasons the ordered steps differ, and the declared steps that don't run as declared."""
    wanted, ran = [_key(s) for s in declared], [_key(s) for s in actual]
    if wanted == ran:
        return [], []
    missing = [s for s in declared if _key(s) not in ran]
    extra = [s for s in actual if _key(s) not in wanted]
    reasons = []
    if not missing and not extra:
        reasons.append({"kind": "step_order_or_count_drift"})
    for want in missing:
        twin = next((e for e in extra if e["effective"][0] == want["effective"][0]), None)
        if twin is None:
            reasons.append({"kind": "declared_step_not_run", "declared": want["argv"]})
            continue
        extra.remove(twin)
        pair, before = {"declared": want["argv"], "actual": twin["argv"]}, len(reasons)
        if want["effective"] != twin["effective"]:
            reasons.append({"kind": "flag_drift", **pair, "declared_effective": want["effective"],
                            "actual_effective": twin["effective"]})
        if want["launcher"] != twin["launcher"]:
            reasons.append({"kind": "launcher_drift", **pair})
        if want["cwd"] != twin["cwd"]:
            reasons.append({"kind": "cwd_drift", **pair, "declared_cwd": want["cwd"], "actual_cwd": twin["cwd"]})
        if want["profile"] != twin["profile"]:
            reasons.append({"kind": "profile_drift", **pair, "declared_profile": want["profile"],
                            "actual_profile": twin["profile"]})
        if want["scripts"] != twin["scripts"]:
            reasons.append({"kind": "script_drift", **pair, "detail": "the two resolve different package scripts"})
        if len(reasons) == before:  # another spelling of the same command is still another command
            reasons.append({"kind": "argv_drift", **pair})
    reasons += [{"kind": "undeclared_step_run", "actual": e["argv"]} for e in extra]
    if not reasons:  # the steps differ, so there is always a reason
        reasons.append({"kind": "steps_differ"})
    return reasons, [s["argv"] for s in missing]


def _ids(mapping) -> set:
    return {k for k in mapping if type(k) is str and _ID.match(k)} if type(mapping) is dict else set()


def check(table, declared, scripts_by_dir=None, env=None, pinned=None) -> dict:
    """Compares what ``table`` would run with what ``declared`` says. Never raises.

    ``pinned`` optionally maps recipe ids to fingerprints that earlier records
    were made with; a different fingerprint now is a mismatch.
    """
    problems = []
    if type(table) is not dict or not table or _ids(table) != set(table):
        problems.append("table_not_understood")
    if type(declared) is not dict or not declared or _ids(declared) != set(declared):
        problems.append("declaration_not_understood")
    if not problems and set(table) != set(declared):
        problems.append("declaration_and_table_name_different_recipes")
    if pinned is not None and (type(pinned) is not dict or not all(
            type(v) is str and _HEX.match(v) for v in pinned.values())):
        problems.append("pinned_fingerprints_not_understood")
        pinned = None
    if scripts_by_dir is not None and type(scripts_by_dir) is not dict:
        problems.append("package_scripts_not_understood")
    try:
        env = _env(env)
    except Ambiguous as problem:
        problems.append(str(problem))
        env = {}
    recipes = {}
    for recipe in sorted(_ids(table) | _ids(declared)):
        entry = recipes[recipe] = {"status": AMBIGUOUS, "fresh_required": True, "reasons": [],
                                   "fingerprint": None, "actual": None, "declared": None,
                                   "declared_steps_not_run_as_declared": []}
        try:
            if recipe not in _ids(table):
                raise Ambiguous("declared_but_not_in_table")
            actual = derive(recipe, table[recipe], scripts_by_dir, env)
            if recipe not in _ids(declared):
                raise Ambiguous("in_table_but_not_declared")
            said, reasons = _declared_identity(recipe, declared[recipe], scripts_by_dir, env)
            more, not_run = _compare(said["steps"], actual["steps"])
            reasons += more
            print_now = fingerprint(actual)
            if pinned is not None and pinned.get(recipe) != print_now:
                reasons.append({"kind": "fingerprint_drift" if recipe in pinned else "fingerprint_not_pinned"})
            entry.update(actual=actual, declared=said, fingerprint=print_now, reasons=reasons,
                         declared_steps_not_run_as_declared=not_run,
                         status=MISMATCH if reasons or not_run else MATCH)
        except Ambiguous as problem:
            entry["reasons"] = [{"kind": "ambiguous", "detail": str(problem)}]
        except Exception as problem:  # never let a surprise read as a match
            entry.update(status=AMBIGUOUS, fingerprint=None,
                         reasons=[{"kind": "ambiguous", "detail": f"error:{type(problem).__name__}"}])
        entry["fresh_required"] = bool(problems) or entry["status"] != MATCH
    statuses = {e["status"] for e in recipes.values()}
    return {"schema": SCHEMA, "observation_only": True, "authorizes_reuse": False, "basis": LIVE,
            "status": (AMBIGUOUS if problems or AMBIGUOUS in statuses or not recipes
                       else MISMATCH if MISMATCH in statuses else MATCH),
            "global_reasons": problems,
            "fresh_required": sorted(r for r, e in recipes.items() if e["fresh_required"]),
            "recipes": recipes}


_ENTRY_KEYS = frozenset({"status", "fresh_required", "reasons", "fingerprint", "actual", "declared",
                         "declared_steps_not_run_as_declared"})
_REPORT_KEYS = frozenset({"schema", "observation_only", "authorizes_reuse", "basis", "status", "global_reasons",
                          "fresh_required", "recipes"})


class _Contradiction(ValueError):
    """A report that disagrees with itself or is about something else."""


def _cleared(recipe: str, entry) -> bool:
    """True when the entry clears its recipe, False when it consistently does not.

    A match is re-derived from the identities the entry carries: they must be
    about this recipe, give this fingerprint, and have identical steps.
    """
    if type(entry) is not dict or set(entry) != _ENTRY_KEYS:
        raise _Contradiction
    status, fresh, reasons = entry["status"], entry["fresh_required"], entry["reasons"]
    not_run, actual, said = entry["declared_steps_not_run_as_declared"], entry["actual"], entry["declared"]
    if type(fresh) is not bool or type(reasons) is not list or type(not_run) is not list:
        raise _Contradiction
    for identity in (actual, said):
        if identity is not None and (type(identity) is not dict or identity.get("recipe") != recipe):
            raise _Contradiction
    if actual is not None and entry["fingerprint"] != fingerprint(actual):
        raise _Contradiction
    if status == MATCH:
        if (fresh or reasons or not_run or actual is None or said is None or not actual["steps"]
                or type(entry["fingerprint"]) is not str or not _HEX.match(entry["fingerprint"])
                or [_key(s) for s in said["steps"]] != [_key(s) for s in actual["steps"]]):
            raise _Contradiction
        return True
    if status not in (MISMATCH, AMBIGUOUS) or not fresh or not (reasons or not_run):
        raise _Contradiction
    return False


def must_run(affected, report, known, fingerprints=None) -> set:
    """``affected`` plus every recipe of ``known`` that ``report`` does not clear.

    Only ever adds. All of ``known`` is returned for anything uncertain:

    - ``affected`` is the selector's answer and, as in the driver, must be a
      ``set`` or ``frozenset`` of known recipe ids;
    - the report must be a live one, for exactly the recipes of ``known``;
    - the report must agree with itself: its overall status and its list of
      recipes to run fresh must follow from its entries, and each entry's
      status must follow from the identities and fingerprint it carries, which
      must be about that recipe;
    - with ``fingerprints`` (``{recipe: fingerprint}`` the caller derived from
      the table it is about to run), every recipe's fingerprint must be the
      caller's.
    """
    if type(known) not in (set, frozenset, list, tuple) or not known or not all(
            type(k) is str and _ID.match(k) for k in known):
        raise ValueError("known must be a non-empty collection of recipe ids")
    known = set(known)
    try:
        if type(affected) not in (set, frozenset) or not all(type(x) is str and x in known for x in affected):
            return known
        if (type(report) is not dict or set(report) != _REPORT_KEYS or report["schema"] != SCHEMA
                or report["basis"] != LIVE or report["observation_only"] is not True
                or report["authorizes_reuse"] is not False or report["global_reasons"] != []
                or type(report["recipes"]) is not dict or set(report["recipes"]) != known):
            return known
        if fingerprints is not None and (type(fingerprints) is not dict or set(fingerprints) != known or any(
                report["recipes"][r]["fingerprint"] != fingerprints[r] for r in known)):
            return known
        cleared = {recipe for recipe, entry in report["recipes"].items() if _cleared(recipe, entry)}
        statuses = {entry["status"] for entry in report["recipes"].values()}
        overall = AMBIGUOUS if AMBIGUOUS in statuses else MISMATCH if MISMATCH in statuses else MATCH
        if report["status"] != overall or report["fresh_required"] != sorted(known - cleared):
            return known
        return set(affected) | (known - cleared)
    except Exception:
        return known


# ---- reading a checkout (no import, no execution) -------------------------

_REFLECTION = frozenset({"globals", "vars", "locals", "setattr", "delattr", "exec", "eval", "compile", "__import__"})
_MUTATORS = frozenset({"append", "extend", "insert", "remove", "pop", "clear", "sort", "reverse", "update",
                       "setdefault", "popitem", "__setitem__", "__delitem__", "__ior__", "__iadd__"})
_READERS = frozenset({"set", "sorted", "list", "tuple", "frozenset", "len"})
_COPIERS = {"copy": "deepcopy", "json": "dumps"}
_COMMAND_KEYS = frozenset({"argv", "steps", "dir", "preflight", "tools"})


class _Unstable(ValueError):
    """A literal that something in the file may change after it is defined."""


def _bindings(tree: ast.AST) -> dict:
    """How often each name is bound anywhere in the file."""
    count: dict = {}

    def add(name, times=1):
        count[name] = count.get(name, 0) + times

    for node in ast.walk(tree):
        if isinstance(node, ast.Name) and not isinstance(node.ctx, ast.Load):
            add(node.id)
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            add(node.name)
        elif isinstance(node, ast.arg):
            add(node.arg)
        elif isinstance(node, ast.alias):
            add((node.asname or node.name).split(".")[0])
        elif isinstance(node, (ast.Global, ast.Nonlocal)):
            for name in node.names:
                add(name, 2)
        elif isinstance(node, ast.ExceptHandler) and node.name:
            add(node.name)
        elif isinstance(node, (ast.MatchAs, ast.MatchStar)) and node.name:
            add(node.name)
        elif isinstance(node, ast.MatchMapping) and node.rest:
            add(node.rest)
    return count


def _written(node: ast.AST, parents: dict) -> bool:
    """Is this subscript, or something inside what it yields, assigned, deleted or changed in place?"""
    while True:
        if not isinstance(getattr(node, "ctx", ast.Load()), ast.Load):
            return True
        parent = parents.get(node)
        if isinstance(parent, ast.Subscript) and parent.value is node:
            node = parent
        elif isinstance(parent, ast.Attribute) and parent.value is node:
            call = parents.get(parent)
            return parent.attr in _MUTATORS and isinstance(call, ast.Call) and call.func is parent
        else:
            return isinstance(parent, ast.AugAssign) and parent.target is node


def _read_only(node: ast.AST, parents: dict, tree: ast.Module, bound: dict, flat: bool, depth: int = 0) -> bool:
    """Is this use of a name a read that cannot leave anyone holding the object itself?"""
    child, parent = node, parents.get(node)
    while True:
        if isinstance(parent, ast.IfExp):
            if child is parent.test:
                return True
        elif isinstance(parent, ast.Dict):
            index = next((i for i, v in enumerate(parent.values) if v is child), None)
            if index is None:
                return False
            if parent.keys[index] is None:  # {**name}: a copy of the top level only
                return flat and child is node
        elif isinstance(parent, ast.keyword):
            pass
        elif isinstance(parent, ast.Compare):
            return True
        elif isinstance(parent, (ast.For, ast.comprehension)):
            return child is parent.iter  # iterating a dict gives its keys
        elif isinstance(parent, ast.Call) and child is not parent.func:
            return _call_only_reads(parent, child, parents, tree, bound, flat, depth)
        else:
            return False
        child, parent = parent, parents.get(parent)


def _call_only_reads(call: ast.Call, arg: ast.AST, parents: dict, tree: ast.Module, bound: dict,
                     flat: bool, depth: int) -> bool:
    func = call.func
    if isinstance(func, ast.Name) and func.id in _READERS and func.id not in bound:
        return True
    if (isinstance(func, ast.Attribute) and isinstance(func.value, ast.Name)
            and _COPIERS.get(func.value.id) == func.attr and bound.get(func.value.id) == 1
            and any(isinstance(n, ast.Import) and any(a.name == func.value.id and a.asname is None for a in n.names)
                    for n in tree.body)):
        return True
    # A function of this file: follow the parameter the value arrives in.
    if not isinstance(func, ast.Name) or bound.get(func.id) != 1 or depth >= 3:
        return False
    target = next((n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == func.id), None)
    if target is None or target.decorator_list or any(isinstance(a, ast.Starred) for a in call.args):
        return False
    names = [a.arg for a in target.args.posonlyargs + target.args.args]
    if isinstance(arg, ast.keyword):
        param = arg.arg if arg.arg in names + [a.arg for a in target.args.kwonlyargs] else None
    else:
        index = next((i for i, a in enumerate(call.args) if a is arg), None)
        param = names[index] if index is not None and index < len(names) else None
    if param is None:
        return False
    uses = [n for n in ast.walk(target) if isinstance(n, ast.Name) and n.id == param]
    return all(isinstance(n.ctx, ast.Load) and _read_only(n, parents, tree, bound, flat, depth + 1) for n in uses)


def _literal(tree: ast.Module, name: str):
    """A top-level literal, accepted only when nothing in the file can change it afterwards.

    Raises ``KeyError`` when the name is not assigned a literal at the top
    level, ``_Unstable`` when it is bound more than once, reached by reflection,
    or used in any way other than a read that copies.
    """
    found = [n for n in tree.body
             if (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == name for t in n.targets))
             or (isinstance(n, ast.AnnAssign) and isinstance(n.target, ast.Name) and n.target.id == name)]
    if not found:
        raise KeyError(name)
    node = found[0]
    if len(found) != 1 or (isinstance(node, ast.Assign) and len(node.targets) != 1) or node.value is None:
        raise _Unstable(name)
    value = ast.literal_eval(node.value)
    bound = _bindings(tree)
    if bound.get(name) != 1 or "*" in bound:
        raise _Unstable(name)
    flat = type(value) is dict and all(_plain(v) for v in value.values())
    parents = {child: parent for parent in ast.walk(tree) for child in ast.iter_child_nodes(parent)}
    for other in ast.walk(tree):
        if isinstance(other, ast.Name):
            if other.id in _REFLECTION or (other.id == name and isinstance(other.ctx, ast.Load)
                                           and not _read_only(other, parents, tree, bound, flat)):
                raise _Unstable(name)
        elif isinstance(other, ast.Attribute) and other.attr in (name, "__dict__"):
            raise _Unstable(name)
        elif isinstance(other, ast.Constant) and type(other.value) is str and other.value == name:
            raise _Unstable(name)
        elif (isinstance(other, ast.Subscript) and isinstance(other.slice, ast.Constant)
              and other.slice.value in _COMMAND_KEYS and _written(other, parents)):
            raise _Unstable(name)
    return value


def _no_duplicates(pairs):
    keys = [k for k, _ in pairs]
    if len(keys) != len(set(keys)):
        raise ValueError("duplicate key")
    return dict(pairs)


def read_scripts(repo_root, folders) -> dict:
    """``{folder: scripts}`` for the folders that have a ``package.json``.

    A manifest that can't be read reliably (not JSON, a repeated key, an
    ``.npmrc`` beside it) gives a value that makes every step there ambiguous.
    """
    repo_root, out = Path(repo_root), {}
    for folder in sorted({_cwd(f) for f in folders}):
        try:
            text = (repo_root / folder / "package.json").read_text()
        except OSError:
            continue
        try:
            scripts = json.loads(text, object_pairs_hook=_no_duplicates).get("scripts", {})
            if (repo_root / folder / ".npmrc").exists():
                raise ValueError("npm configuration beside the manifest is not read")
            out[folder] = scripts
        except (ValueError, AttributeError, RecursionError):
            out[folder] = "unreadable"  # there is a manifest, and it can't be trusted
    return out


def _folders(*sources) -> set:
    folders = {""}
    for source, said in sources:
        for spec in source.values() if type(source) is dict else ():
            try:
                folders |= {_cwd(folder) for _, folder, _ in _spec_steps(spec, said)}
                folders.add(_cwd(spec.get("dir", "")))
            except Ambiguous:
                pass
    return folders


def check_live(table, inputs_doc, repo_root, env=None, pinned=None) -> dict:
    """``check`` for the driver: its live table, the selector's ``__doc__`` and the checkout npm reads.

    Never raises. Reads only ``package.json`` (and notices ``.npmrc``) in the folders the steps run in.
    """
    try:
        declared = declared_from_doc(inputs_doc)
        scripts = read_scripts(repo_root, _folders((table, False), (declared, True)))
    except Exception:
        declared, scripts = None, "unreadable"
    return check(table, declared, scripts, env, pinned)


def read_pilot(pilot_dir, repo_root) -> dict:
    """What a checkout declares and would run: ``table``, ``declared``, ``scripts``, ``env``, ``problems``."""
    pilot_dir, repo_root = Path(pilot_dir), Path(repo_root)
    out = {"table": None, "declared": None, "scripts": {}, "env": None, "problems": []}
    try:
        tree = ast.parse((pilot_dir / "inputs.py").read_text())
        if any(isinstance(n, ast.Name) and n.id == "__doc__" for n in ast.walk(tree)):
            out["problems"].append("inputs_py_docstring_may_change_after_definition")
        else:
            out["declared"] = declared_from_doc(ast.get_docstring(tree))
    except (OSError, SyntaxError, ValueError):
        out["problems"].append("inputs_py_unreadable")
    try:
        tree = ast.parse((pilot_dir / "run.py").read_text())
        out["table"] = _literal(tree, "RECIPES")
        try:
            out["env"] = _literal(tree, "FIXED_ENV")
        except KeyError:
            out["env"] = {}
    except _Unstable as problem:
        out["table"] = None
        out["problems"].append(f"run_py_may_change_after_definition:{problem}")
    except (OSError, SyntaxError, ValueError, KeyError, RecursionError):
        out["table"] = None
        out["problems"].append("run_py_unreadable")
    out["scripts"] = read_scripts(repo_root, _folders((out["table"], False), (out["declared"], True)))
    return out


def check_checkout(pilot_dir, repo_root, pinned=None) -> dict:
    """Offline audit of a checkout's files. Never raises; an unreadable file is ambiguous.

    The statuses say whether the source as written matches its declaration.
    The report clears nothing: every recipe is ``fresh_required``.
    """
    try:
        found = read_pilot(pilot_dir, repo_root)
    except Exception as problem:
        found = {"table": None, "declared": None, "scripts": {}, "env": None,
                 "problems": [f"error:{type(problem).__name__}"]}
    report = check(found["table"], found["declared"], found["scripts"], found["env"], pinned)
    if found["problems"]:
        report["global_reasons"] = found["problems"] + report["global_reasons"]
        report["status"] = AMBIGUOUS
    report["basis"] = STATIC
    for entry in report["recipes"].values():
        entry["fresh_required"] = True
    report["fresh_required"] = sorted(report["recipes"])
    return report


def main(argv=None) -> int:
    here = Path(__file__).resolve().parent
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--pilot-dir", default=str(here), help="folder holding inputs.py and run.py")
    parser.add_argument("--repo", default=str(here.parents[2]), help="checkout root (for package.json)")
    args = parser.parse_args(argv)
    report = check_checkout(args.pilot_dir, args.repo)
    sys.stdout.write(json.dumps(report, indent=2, sort_keys=True) + "\n")
    differ = sorted(r for r, e in report["recipes"].items() if e["status"] != MATCH)
    print(f"recipe contract: {report['status']}; not matching the declaration: "
          f"{', '.join(differ) or 'nothing'} (offline audit of source, clears nothing, observation only)",
          file=sys.stderr)
    return 0 if report["status"] == MATCH else 1


if __name__ == "__main__":
    sys.exit(main())
