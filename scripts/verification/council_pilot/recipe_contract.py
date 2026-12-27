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
checkout), the build profile, and the package scripts the command resolves to:

- ``npm test`` and ``npm run <name>`` resolve to the script text in the
  ``package.json`` of the step's folder, with its ``pre``/``post`` hooks. The
  *effective* command is the script's words plus anything after ``--``. A
  script or hook that starts npm, npx or a shell would run further scripts
  that are not part of the identity, so it is ambiguous.
- ``npx <tool> ...`` is the tool invocation itself.
- ``cargo``: ``--release`` / ``--profile`` set the profile, otherwise the
  subcommand's default (``dev`` for ``test``).

``fingerprint`` is a SHA-256 over that identity. A changed flag, a reordered
argument, another folder or an edited script gives another fingerprint.

Verdicts
--------
Per recipe: ``match`` (declared steps and actual steps have identical argument
lists, folders and profiles, in order; ``npm t`` is not ``npm test``), ``mismatch`` (they differ; ``reasons`` say how), or ``ambiguous`` (an
identity could not be established: a script with shell syntax, a missing
script, a command given as a string, an unreadable declaration, ...). Mismatch
and ambiguity both require a fresh run. If the declaration and the table don't
even name the same recipes, every recipe requires a fresh run.

A fresh run does not repair a mismatch: a declared step that the driver never
runs (``declared_steps_not_run_as_declared``) stays unverified until the
declaration or the table is corrected.

Integration (for the driver; this module edits nothing)
--------------------------------------------------------
- ``check_checkout(pilot_dir, repo_root)`` reads ``inputs.py``'s docstring,
  ``run.py``'s ``RECIPES`` and ``FIXED_ENV`` (parsed as literals, never
  imported or executed) and the ``package.json`` files, and returns a report.
- ``must_run(affected, report, known)`` returns ``affected`` plus every recipe
  the report does not clear. It never returns less than ``affected``, and
  returns all of ``known`` for anything it does not recognise.
- ``check(..., pinned={recipe: fingerprint})`` also requires a fresh run when a
  recipe's fingerprint differs from the one a record was made with.

Limits
------
- The declaration is prose. ``declared_from_doc`` reads only the "Recipe IDs"
  list in the shape ``inputs.py`` uses today and treats anything else as
  ambiguous. Free comments in parentheses are not interpreted. A caller with a
  structured declaration should pass that instead.
- Static: it does not see what a tool does with its arguments, configuration
  files, environment beyond the profile variables named below, or whether a
  binary on PATH is the expected one.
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

SCHEMA = "council-pilot-recipe-contract-v1"
MATCH, MISMATCH, AMBIGUOUS = "match", "mismatch", "ambiguous"

_ID = re.compile(r"[a-z][a-z0-9_]*\Z")
_SEGMENT = re.compile(r"[A-Za-z0-9_@.][A-Za-z0-9._@-]*\Z")
_HEX = re.compile(r"[0-9a-f]{64}\Z")
_SHELL = frozenset("&|;<>$`(){}[]*?~#!\\\"'\n\r\t=")
# Programs whose real work is decided somewhere this module can't read.
_OPAQUE = frozenset({"yarn", "pnpm", "bun", "make", "just", "sh", "bash", "zsh", "env", "xargs", "sudo"})
_CARGO_DEV = frozenset({"build", "check", "test", "run", "rustc", "doc", "clippy"})
_CARGO_RELEASE = frozenset({"bench", "install"})
_NODE_TOOLS = frozenset({"vite", "vitest", "svelte-check", "node", "tsc"})
_CARGO_ENV = ("CARGO_PROFILE_", "CARGO_BUILD_", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS")


class Ambiguous(ValueError):
    """An identity or a declaration could not be established."""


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


def _script_words(text) -> list[str]:
    """A package script as plain words. One that starts another launcher hides what really runs."""
    words = _words(text, "package_script")
    if words[0] in _OPAQUE or words[0] in ("npm", "npx"):
        raise Ambiguous("package_script_runs_another_launcher")
    return words


def _profile(effective: list[str], env: dict) -> str | None:
    program, rest = effective[0], effective[1:]
    if program == "cargo":
        if any(k.startswith(_CARGO_ENV) for k in env):
            raise Ambiguous("environment_changes_cargo_profile")
        found = []
        for i, word in enumerate(rest):
            if word in ("--release", "-r"):
                found.append("release")
            elif word == "--profile":
                if i + 1 >= len(rest):
                    raise Ambiguous("profile_flag_without_value")
                found.append(rest[i + 1])
            elif word.startswith("--profile="):
                found.append(word.split("=", 1)[1])
        if len(found) > 1 or (found and not found[0]):
            raise Ambiguous("profile_given_more_than_once")
        if found:
            return found[0]
        sub = next((w for w in rest if not w.startswith(("-", "+"))), None)
        return "dev" if sub in _CARGO_DEV else "release" if sub in _CARGO_RELEASE else None
    if program in _NODE_TOOLS:
        if "NODE_ENV" in env or "MODE" in env:
            raise Ambiguous("environment_changes_node_mode")
        modes = [rest[i + 1] if w == "--mode" and i + 1 < len(rest) else w.split("=", 1)[1]
                 for i, w in enumerate(rest) if w == "--mode" or w.startswith("--mode=")]
        if len(modes) > 1 or (modes and (not modes[0] or modes[0] == "--mode")):
            raise Ambiguous("profile_given_more_than_once")
        return modes[0] if modes else None
    return None


def _step(argv, cwd, scripts_by_dir: dict, env: dict) -> dict:
    argv, cwd = _argv(argv), _cwd(cwd)
    program, scripts, launcher, effective = argv[0], {}, "direct", list(argv)
    if program in _OPAQUE:
        raise Ambiguous("opaque_launcher")
    if program == "npm":
        if len(argv) < 2:
            raise Ambiguous("npm_without_subcommand")
        if argv[1] in ("test", "t", "tst"):
            name, rest = "test", argv[2:]
        elif argv[1] in ("run", "run-script") and len(argv) > 2 and not argv[2].startswith("-"):
            name, rest = argv[2], argv[3:]
        else:
            raise Ambiguous("npm_subcommand_not_understood")
        if rest and rest[0] != "--":
            raise Ambiguous("npm_options_not_understood")
        table = scripts_by_dir.get(cwd) if type(scripts_by_dir) is dict else None
        if type(table) is not dict:
            raise Ambiguous("package_scripts_unavailable")
        if type(table.get(name)) is not str:
            raise Ambiguous(f"package_script_missing:{name}")
        for hook in (f"pre{name}", name, f"post{name}"):
            if hook in table:
                if type(table[hook]) is not str:
                    raise Ambiguous(f"package_script_not_text:{hook}")
                # Hooks run too. One that starts npm, npx or a shell would run scripts
                # this identity doesn't hold, so it is refused like the script itself.
                _script_words(table[hook])
                scripts[hook] = table[hook]
        effective = _script_words(table[name]) + rest[1:]
        launcher = "npm-script"
    elif program == "npx":
        if len(argv) < 2 or argv[1].startswith("-"):
            raise Ambiguous("npx_options_not_understood")
        effective, launcher = argv[1:], "npx"
        if effective[0] in _OPAQUE:
            raise Ambiguous("opaque_launcher")
    return {"argv": argv, "cwd": cwd, "profile": _profile(effective, env), "launcher": launcher,
            "scripts": scripts, "effective": effective}


def _spec_steps(spec) -> list[tuple]:
    """(argv, folder, declared notes) for a table entry or a declaration."""
    if type(spec) is not dict:
        raise Ambiguous("recipe_not_described")
    folder = spec.get("dir", "")
    if ("argv" in spec) == ("steps" in spec):
        raise Ambiguous("recipe_needs_argv_or_steps")
    if "argv" in spec:
        return [(spec["argv"], folder, {})]
    if type(spec["steps"]) not in (list, tuple) or not spec["steps"]:
        raise Ambiguous("recipe_has_no_steps")
    out = []
    for step in spec["steps"]:
        if type(step) is dict:
            if "argv" not in step or not set(step) <= {"argv", "dir", "profile", "tool", "scripts"}:
                raise Ambiguous("step_not_understood")
            out.append((step["argv"], step.get("dir", folder),
                        {k: step[k] for k in ("profile", "tool", "scripts") if k in step}))
        else:
            out.append((step, folder, {}))
    return out


def _env(env) -> dict:
    if env is None:
        return {}
    if type(env) is not dict or not all(type(k) is str and type(v) is str for k, v in env.items()):
        raise Ambiguous("environment_not_understood")
    return env


def derive(recipe: str, spec: dict, scripts_by_dir: dict | None = None, env: dict | None = None) -> dict:
    """The identity of what a recipe would execute. Raises ``Ambiguous`` when it can't be told.

    ``spec`` is a ``run.py`` table entry (``dir``, ``argv``, optional
    ``preflight``) or ``{"dir": ..., "steps": [argv, ...]}``. ``scripts_by_dir``
    maps a folder ("" is the checkout root) to its ``package.json`` scripts.
    """
    if type(recipe) is not str or not _ID.match(recipe):
        raise Ambiguous("recipe_id_not_understood")
    env = _env(env)
    steps = [_step(argv, folder, scripts_by_dir or {}, env) for argv, folder, _ in _spec_steps(spec)]
    preflight = spec.get("preflight")
    return {"recipe": recipe, "steps": steps,
            "preflight": _argv(preflight) if preflight is not None else None}


def fingerprint(identity: dict) -> str:
    """SHA-256 of an identity from ``derive``."""
    body = {"schema": SCHEMA, "recipe": identity["recipe"], "steps": identity["steps"],
            "preflight": identity["preflight"]}
    return hashlib.sha256(json.dumps(body, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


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
            key, value = (("profile", profile.group(1)) if profile else
                          ("tool", clause) if re.fullmatch(r"[A-Za-z][A-Za-z0-9._-]*", clause) else (None, None))
            if key:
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
    identity = derive(recipe, spec, scripts_by_dir, env)
    reasons = []
    for step, (_, _, notes) in zip(identity["steps"], _spec_steps(spec)):
        if "profile" in notes and notes["profile"] != step["profile"]:
            raise Ambiguous("declared_profile_contradicts_declared_command")
        if "tool" in notes and notes["tool"] != step["effective"][0]:
            reasons.append({"kind": "script_drift", "declared": step["argv"],
                            "detail": f"declared tool {notes['tool']!r}, resolves to {step['effective'][0]!r}"})
        pins = notes.get("scripts", {})
        if type(pins) is not dict:
            raise Ambiguous("declared_scripts_not_understood")
        for name, text in sorted(pins.items()):
            if step["scripts"].get(name) != text:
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
            entry["actual"] = derive(recipe, table[recipe], scripts_by_dir, env)
            entry["fingerprint"] = fingerprint(entry["actual"])
            if recipe not in _ids(declared):
                raise Ambiguous("in_table_but_not_declared")
            entry["declared"], reasons = _declared_identity(recipe, declared[recipe], scripts_by_dir, env)
            more, entry["declared_steps_not_run_as_declared"] = _compare(
                entry["declared"]["steps"], entry["actual"]["steps"])
            reasons += more
            if pinned is not None and pinned.get(recipe) != entry["fingerprint"]:
                reasons.append({"kind": "fingerprint_drift" if recipe in pinned else "fingerprint_not_pinned"})
            entry["reasons"] = reasons
            entry["status"] = MISMATCH if reasons or entry["declared_steps_not_run_as_declared"] else MATCH
        except Ambiguous as problem:
            entry["reasons"] = [{"kind": "ambiguous", "detail": str(problem)}]
        except Exception as problem:  # never let a surprise read as a match
            entry["status"], entry["reasons"] = AMBIGUOUS, [{"kind": "ambiguous",
                                                             "detail": f"error:{type(problem).__name__}"}]
        entry["fresh_required"] = bool(problems) or entry["status"] != MATCH
    statuses = {e["status"] for e in recipes.values()}
    return {"schema": SCHEMA, "observation_only": True, "authorizes_reuse": False,
            "status": (AMBIGUOUS if problems or AMBIGUOUS in statuses or not recipes
                       else MISMATCH if MISMATCH in statuses else MATCH),
            "global_reasons": problems,
            "fresh_required": sorted(r for r, e in recipes.items() if e["fresh_required"]),
            "recipes": recipes}


def must_run(affected, report, known) -> set:
    """``affected`` plus every recipe of ``known`` that ``report`` does not clear.

    Only ever adds. Anything unrecognised (the report, ``affected``, a recipe
    the report doesn't cover) returns all of ``known``.
    """
    if type(known) not in (set, frozenset, list, tuple) or not known or not all(
            type(k) is str and _ID.match(k) for k in known):
        raise ValueError("known must be a non-empty collection of recipe ids")
    known = set(known)
    try:
        if type(affected) not in (set, frozenset, list, tuple) or not set(affected) <= known:
            return known
        recipes = report.get("recipes") if type(report) is dict else None
        if (type(recipes) is not dict or report.get("schema") != SCHEMA
                or report.get("authorizes_reuse") is not False or report.get("global_reasons") != []
                or set(recipes) != known):
            return known
        out = set(affected)
        for recipe, entry in recipes.items():
            cleared = (type(entry) is dict and entry.get("status") == MATCH
                       and entry.get("fresh_required") is False and entry.get("reasons") == []
                       and entry.get("declared_steps_not_run_as_declared") == []
                       and type(entry.get("fingerprint")) is str and _HEX.match(entry["fingerprint"]))
            if not cleared:
                out.add(recipe)
        return out
    except Exception:
        return known


# ---- reading a checkout (no import, no execution) -------------------------

def _literal(tree: ast.Module, name: str):
    for node in tree.body:
        targets = (node.targets if isinstance(node, ast.Assign) else
                   [node.target] if isinstance(node, ast.AnnAssign) and node.value is not None else [])
        if any(isinstance(t, ast.Name) and t.id == name for t in targets):
            return ast.literal_eval(node.value)
    raise KeyError(name)


def read_pilot(pilot_dir, repo_root) -> dict:
    """What a checkout declares and would run: ``table``, ``declared``, ``scripts``, ``env``, ``problems``."""
    pilot_dir, repo_root = Path(pilot_dir), Path(repo_root)
    out = {"table": None, "declared": None, "scripts": {}, "env": None, "problems": []}
    try:
        out["declared"] = declared_from_doc(ast.get_docstring(ast.parse((pilot_dir / "inputs.py").read_text())))
    except (OSError, SyntaxError, ValueError):
        out["problems"].append("inputs_py_unreadable")
    try:
        tree = ast.parse((pilot_dir / "run.py").read_text())
        out["table"] = _literal(tree, "RECIPES")
        try:
            out["env"] = _literal(tree, "FIXED_ENV")
        except KeyError:
            out["env"] = {}
    except (OSError, SyntaxError, ValueError, KeyError):
        out["problems"].append("run_py_unreadable")
    folders = {""}
    for source in (out["table"], out["declared"]):
        for spec in source.values() if type(source) is dict else ():
            try:
                folders |= {_cwd(folder) for _, folder, _ in _spec_steps(spec)}
            except Ambiguous:
                pass
    for folder in sorted(folders):
        try:
            scripts = json.loads((repo_root / folder / "package.json").read_text()).get("scripts")
            if type(scripts) is dict:
                out["scripts"][folder] = scripts
        except (OSError, ValueError, AttributeError):
            pass
    return out


def check_checkout(pilot_dir, repo_root, pinned=None) -> dict:
    """``check`` over the files of a checkout. Never raises; an unreadable file is ambiguous."""
    try:
        found = read_pilot(pilot_dir, repo_root)
    except Exception as problem:
        found = {"table": None, "declared": None, "scripts": {}, "env": None,
                 "problems": [f"error:{type(problem).__name__}"]}
    report = check(found["table"], found["declared"], found["scripts"], found["env"], pinned)
    if found["problems"]:
        report["global_reasons"] = found["problems"] + report["global_reasons"]
        report["status"] = AMBIGUOUS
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
    print(f"recipe contract: {report['status']}; fresh run required for "
          f"{', '.join(report['fresh_required']) or 'nothing'} (observation only)", file=sys.stderr)
    return 0 if report["status"] == MATCH else 1


if __name__ == "__main__":
    sys.exit(main())
