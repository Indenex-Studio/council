"""Which Council checks need a fresh run after a set of path changes.

Opt-in and observation-only. ``affected`` is a pure function over path strings:
it reads no files, runs nothing, and has no authority to approve, skip or
reorder a check. Nothing in Council, CI or a release imports it. A caller may
only record its answer next to what the full checks actually did.

Recipe IDs (the checks an answer refers to, as this module understands them):

- ``rust``        ``cargo test --lib`` in ``src-tauri`` (dev profile; CI's "Unit tests").
- ``frontend``    ``npm test`` (vitest) and ``npm run build`` (vite).
- ``types``       ``npx svelte-check --threshold error``.
- ``environment`` ``python3 -m unittest discover -s scripts/verification/environment``.

The caller passes both sides of a rename and the path of a delete. Paths that
all fall under one answer return it. Anything the table below doesn't recognise
exactly returns every recipe, and one such path decides the whole answer. A
mixed change (paths with different non-empty answers, such as a Rust file with
a front-end file) returns every recipe too: the table is audited per area, not
for interactions between areas.

The table was audited against Council main at 1cee2608. What made it this shape:

- Rust reads outside ``src-tauri``: ``include_str!`` of ``docs/samples/*.jsonl``,
  of ``scripts/orchestration-bench/baseline.json`` and of
  ``node_modules/mermaid/dist/mermaid.min.js`` (so the npm manifest and lockfile
  reach the Rust build); a unit test runs ``scripts/gen-remote-dispatch.py
  --check`` over ``commands.rs`` and the generated ``remote/dispatch.rs``; tests
  start the fakes in ``src-tauri/tests/fakes``.
- ``build.rs`` is ``tauri_build::build()`` and ``lib.rs`` calls
  ``generate_context!()``: ``tauri.conf.json``, ``capabilities`` and ``icons``
  are compile inputs. All of ``src-tauri`` outside the rules below is "all".
- The front end reads Rust's folder: vitest files import
  ``src-tauri/src/optimization/*.snapshot.json`` (one through
  ``import.meta.glob``), and svelte-check type-checks those imports. Those
  snapshots are recorded output, so like every generated name they are "all".
- vitest collects ``*.test.*`` files and svelte-check collects ``*.svelte``
  files from the whole checkout, so script and component extensions are only
  narrowed under ``src``.
- The environment tests use synthetic fixtures, but ``preflight.py`` reads the
  Cargo and npm manifests and lockfiles, which are "all" anyway.

Limits (see also evidence/inputs.json):

- A static table, not a dependency graph. It is correct for the references
  found at the audited commit. ``test_inputs.py`` re-scans the checkout for
  references that cross between the Rust and front-end folders and fails when
  one isn't covered, but that scan is a heuristic over literal strings: a path
  built at run time, or a new reader of an existing file, can escape it.
- ``rust`` means the dev-profile unit tests. A release or ``tauri build``
  embeds the built front end (``frontendDist``), so every front-end change
  reaches that build; it is not one of the four recipes and is not narrowed here.
  That the dev profile doesn't embed ``dist`` is inferred from CI, where the
  test job compiles ``generate_context!()`` without building the front end;
  the Tauri sources were not available offline to confirm it directly.
- Paths only. Toolchain versions, environment variables, system libraries,
  installed ``node_modules``, the Cargo registry, symlinks, submodules, file
  modes and the clock are invisible here and must be keyed by the caller.
- Prose (``README.md``, ``docs/*.md``) returns the empty set: no recipe reads
  it. Other checks (CI builds, reviews) are outside this module.
- Rust unit tests use ``src-tauri`` itself as a working folder for fake CLIs.
  No assertion on other repository files was found, but it was not proven.
"""

from __future__ import annotations

import re

RUST = "rust"
FRONTEND = "frontend"
TYPES = "types"
ENVIRONMENT = "environment"
ALL = frozenset({RUST, FRONTEND, TYPES, ENVIRONMENT})

MAX_PATHS = 2000
MAX_PATH = 240

_NONE: frozenset[str] = frozenset()
_RUST = frozenset({RUST})
_FRONT = frozenset({FRONTEND})
_FRONT_TYPES = frozenset({FRONTEND, TYPES})
_RUST_FRONT_TYPES = frozenset({RUST, FRONTEND, TYPES})
_ENV = frozenset({ENVIRONMENT})

# Canonical repository-relative path: plain ASCII segments joined by single slashes.
_CANONICAL = re.compile(r"[A-Za-z0-9_@.][A-Za-z0-9._@-]*(/[A-Za-z0-9_@.][A-Za-z0-9._@-]*)*\Z")

# Build output and installed dependencies, wherever the segment appears.
_GENERATED_SEGMENTS = frozenset({"target", "node_modules", "dist", "gen", "build", "out", "coverage"})
# Generated but committed.
_GENERATED_FILES = frozenset({"src-tauri/src/remote/dispatch.rs"})
# Names that mark generated or recorded output (x.generated.ts, x.snapshot.json, x.min.js,
# __snapshots__/...), in any letter case. Checked before any narrowing by extension.
_GENERATED_NAME = re.compile(r"generated|autogen|snapshot|(^|[._-])gen[._]|\.min\.|\.snap\Z", re.I)

# Manifests, lockfiles, build scripts and tool configuration, under any folder.
# The part of a name before its first dot, in lower case: Cargo.toml, package.json, build.rs
# and anything else spelled like a manifest or build script, whatever its extension.
_TOOLING_STEMS = frozenset({"cargo", "package", "build", "makefile", "justfile"})
# Any name with a config, conf, lock or toolchain word in it (vite.config.d.ts,
# tauri.linux.conf.json, tsconfig.app.json, Cargo.lock, pnpm-lock.yaml), in any letter case.
_TOOLING_PATTERN = re.compile(r"(^|[._-])(config|conf|lock|shrinkwrap|toolchain)([._-]|\Z)|\A(ts|js)config", re.I)
# Files vitest collects as tests from anywhere in the checkout.
_TEST_FILE = re.compile(r"\.(test|spec)\.", re.I)


def _ext(name: str) -> str:
    return name.rsplit(".", 1)[1] if "." in name[1:] else ""


def classify(path: object) -> tuple[frozenset[str], str]:
    """The recipes one path invalidates, and the rule that decided it."""
    if not isinstance(path, str):
        return ALL, "not a string"
    if not path or len(path) > MAX_PATH or not _CANONICAL.match(path):
        return ALL, "malformed path"
    parts = path.split("/")
    if any(p in (".", "..") or p.endswith(".") for p in parts):
        return ALL, "malformed path"
    if (not _GENERATED_SEGMENTS.isdisjoint(parts) or path in _GENERATED_FILES
            or any(_GENERATED_NAME.search(p) for p in parts)):
        return ALL, "generated path"
    name = parts[-1]
    if any(p.startswith(".") for p in parts):
        return ALL, "hidden file or folder"
    if name.split(".", 1)[0].lower() in _TOOLING_STEMS or _TOOLING_PATTERN.search(name):
        return ALL, "tooling, lockfile or configuration"
    if parts[0] != "src" and _TEST_FILE.search(name):
        return ALL, "test file outside the front-end source"
    ext = _ext(name)
    top, depth = parts[0], len(parts)

    if path == "README.md" or (top == "docs" and depth == 2 and ext == "md"):
        return _NONE, "prose, read by no recipe"
    if parts[:2] == ["docs", "samples"] and depth == 3 and ext == "jsonl":
        return _RUST, "CLI samples included by Rust tests"
    if top == "src" and depth >= 2 and ext in ("ts", "svelte", "css"):
        return _FRONT_TYPES, "front-end source"
    if path == "index.html" or (top == "public" and depth == 2 and ext in ("png", "svg", "ico", "webmanifest", "js")):
        return _FRONT, "front-end entry or static asset"
    if parts[:2] in (["src-tauri", "src"], ["src-tauri", "tests"]) and depth >= 3:
        if ext == "rs":
            return _RUST, "Rust source"
        if parts[1] == "src" and ext == "json":
            return _RUST_FRONT_TYPES, "Rust fixture, importable by front-end tests"
        if parts[:3] == ["src-tauri", "tests", "fakes"] and depth == 4 and ext in ("py", "sh"):
            return _RUST, "fake CLI started by Rust tests"
    if path == "scripts/gen-remote-dispatch.py":
        return _RUST, "generator checked by a Rust test"
    if parts[:3] == ["scripts", "verification", "environment"] and depth == 4 and ext in ("py", "md"):
        return _ENV, "environment preflight tool"
    return ALL, "unknown path"


def affected(paths: list[str]) -> set[str]:
    """Union of the recipe IDs that need a fresh run for these changed paths.

    Never raises. An empty, oversized or non-list input (a tuple included)
    returns every recipe, as does any path that is malformed, unknown,
    generated, or tooling. A mixed change, one whose paths fall under rules
    with different non-empty answers, also returns every recipe; prose next to
    one kind of change keeps that kind's answer.
    """
    if type(paths) is not list or not paths or len(paths) > MAX_PATHS:
        return set(ALL)
    answers: set[frozenset[str]] = set()
    for path in paths:
        recipes, _ = classify(path)
        if recipes == ALL:
            return set(ALL)
        if recipes:
            answers.add(recipes)
    if len(answers) > 1:
        return set(ALL)
    return set(next(iter(answers))) if answers else set()
