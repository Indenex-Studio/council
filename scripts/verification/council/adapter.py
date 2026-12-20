"""Council shadow planner for Verification v1. Read local Git objects only."""

import argparse
from dataclasses import asdict, dataclass
import hashlib
import json
import os
import re
from select import select
import subprocess
import sys
import time


REPOSITORY = "Indenex-Studio/council"


@dataclass(frozen=True)
class Recipe:
    scope: str
    inputs: tuple[str, ...]
    argv: tuple[str, ...] | None
    cwd: str = "."
    dependencies: tuple[str, ...] = ()
    required_artifacts: tuple[str, ...] = ()
    platform: str = "linux-x86_64"
    recipe_version: str = "1"


# Descriptors only. Insertion order is topological and part of the plan.
FRONTEND = ("src/", "public/", "index.html", "package*.json", "frontend configs")
REMOTE = ("scripts/gen-remote-dispatch.py", "src-tauri/src/commands.rs",
          "src-tauri/src/remote/dispatch.rs")
RUST = ("src-tauri/", "docs/samples/", "package*.json", "locked Mermaid JS", *REMOTE)
CARGO_TEST = ("cargo", "test", "--locked", "--offline")
RECIPES = {
    "remote.dispatch": Recipe(
        "Remote command generation and desktop-only exclusions", REMOTE,
        ("python3", "-I", "-B", REMOTE[0], "--check")),
    "rust.lib": Recipe(
        "Rust library including IPC and sample-backed parsers", RUST,
        (*CARGO_TEST, "--lib"), "src-tauri", ("remote.dispatch",)),
    "rust.integration": Recipe(
        "Backend integration and device tests with fakes", RUST,
        (*CARGO_TEST, "--test", "integration", "--test", "devices"),
        "src-tauri", ("rust.lib",)),
    "store.migrations": Recipe(
        "SQLite upgrades, history preservation and idempotence", RUST,
        (*CARGO_TEST, "--lib", "store::schema::tests"), "src-tauri", ("rust.lib",)),
    "frontend.check": Recipe(
        "Svelte and TypeScript diagnostics", FRONTEND,
        ("./node_modules/.bin/svelte-check", "--tsconfig", "./tsconfig.json",
         "--threshold", "error")),
    "frontend.test": Recipe(
        "Vitest including mounted components and the dev mock", FRONTEND,
        ("./node_modules/.bin/vitest", "run")),
    "frontend.build": Recipe(
        "Vite production assets", FRONTEND, ("./node_modules/.bin/vite", "build"),
        dependencies=("frontend.check", "frontend.test"),
        required_artifacts=("frontend.dist",)),
    "native.build": Recipe(
        "Tauri executable with freshly built embedded assets", (*RUST, *FRONTEND),
        ("./node_modules/.bin/tauri", "build", "--no-bundle"),
        dependencies=("rust.lib", "frontend.check", "frontend.test"),
        required_artifacts=("native.council-linux-x86_64",)),
    "security.review": Recipe(
        "Independent review of security boundaries and permissions",
        ("complete candidate", "proposal and integration changes"), None,
        required_artifacts=("security.report",)),
    "release.verify": Recipe(
        "External update compatibility and signed release verification",
        ("complete candidate", "updater configuration", "release workflow and scripts"),
        None, required_artifacts=("council-linux-x86_64", "council-linux-x86_64.sig",
                                  "council.png", "latest.json")),
}


def digest(value):
    data = json.dumps(value, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return "sha256:" + hashlib.sha256(data).hexdigest()


def inputs_for(check_id, source, policy_revision, profile, fingerprints):
    """Expected inputs only. Gate prerequisites consume no output artifacts."""
    recipe = RECIPES[check_id]
    if any(RECIPES[dep].required_artifacts for dep in recipe.dependencies):
        raise Deferred("Verified prerequisite bytes needed before planning.")
    return {
        "source_tree": digest(source),
        "dependencies": digest({
            "snapshot": profile["dependencies"],
            "gates": {dep: fingerprints[dep] for dep in recipe.dependencies},
        }),
        "environment": profile["environment"],
        "toolchain": profile["toolchain"],
        "flags": digest({"cwd": recipe.cwd, "argv": recipe.argv}),
        "recipe": digest({"policy_revision": policy_revision, "check_id": check_id,
                          "definition": asdict(recipe)}),
    }


def _plan(base, head, candidate, tree, policy_revision, profile, reasons):
    source = {"base": base, "head": head, "candidate": candidate, "git_tree": tree}
    checks, exclusions, fingerprints = [], [], {}
    for name, recipe in RECIPES.items():
        if name not in reasons:
            exclusions.append({
                "check_id": name,
                "reason": f"No affected input or dependent check for {recipe.scope}.",
            })
            continue
        inputs = inputs_for(name, source, policy_revision, profile, fingerprints)
        fingerprints[name] = digest(inputs)
        checks.append({
            "check_id": name,
            "input_fingerprint": fingerprints[name],
            "recipe_version": recipe.recipe_version,
            "platform": recipe.platform,
            "dependencies": list(recipe.dependencies),
            "required_artifacts": list(recipe.required_artifacts),
            "selection_reason": reasons[name],
        })
    return {
        "schema_version": 1,
        "repository": REPOSITORY,
        "source_revision": head,
        "base_revision": base,
        "integration_candidate": candidate,
        "policy_revision": policy_revision,
        "required_checks": checks,
        "exclusions": exclusions,
    }


class Deferred(Exception):
    """Report only fixed local diagnostics, never candidate-controlled output."""


def select_checks(paths, *, diverged=False, structural=False):
    """Union affected areas, then close over every gate. Unknowns expand to all."""
    def full(reason):
        return dict.fromkeys(RECIPES, reason)

    if diverged:
        return full("Diverged base and head require full verification.")
    if structural or not paths:
        return full("Structural change or empty comparison requires full verification.")

    reasons = {}

    def require(reason, *checks):
        for name in checks:
            reasons.setdefault(name, reason)

    for path in sorted(paths):
        if path.lower().endswith(".md"):
            return full("Markdown can contain code or be read by an unchanged build hook or importer.")
        if path.startswith(("scripts/verification/", ".github/", ".cargo/")):
            return full("Verification, workflow or policy surface changed.")
        if path in ("src-tauri/src/updater.rs", "src/lib/updates.svelte.ts",
                    "src/lib/UpdateBanner.svelte", "scripts/install.sh", "scripts/release.sh",
                    "src-tauri/tauri.conf.json", "src-tauri/src/lib.rs", "src-tauri/src/main.rs"):
            return full("Update, release or application bootstrap changed.")
        if path in ("package.json", "package-lock.json", "src-tauri/Cargo.toml",
                    "src-tauri/Cargo.lock", "src-tauri/build.rs", "tsconfig.json",
                    "svelte.config.js", "vite.config.ts", "vitest.config.ts"):
            return full("Build, toolchain or shared dependency inputs changed.")
        if path in (*REMOTE, "src/lib/api.svelte.ts", "src/lib/devmock.ts",
                    "src/App.svelte", "src/views/Settings.svelte", "src-tauri/src/settings.rs",
                    "src-tauri/src/mcp/setup.rs", "src-tauri/src/mcp/tools.rs"):
            return full("Update controls, IPC bindings or desktop-only restrictions changed.")
        if (path.startswith(("src-tauri/src/backends/", "src-tauri/src/projects/",
                             "src-tauri/src/remote/", "src-tauri/src/mcp/",
                             "src-tauri/src/github/", "src-tauri/src/artifacts/"))
                or path in ("src-tauri/src/store/signoff.rs", "src-tauri/src/devices.rs",
                            "src-tauri/src/backup.rs", "src-tauri/src/paths.rs",
                            "src-tauri/src/runners.rs", "src-tauri/src/node.rs",
                            "src-tauri/src/setup.rs", "src-tauri/src/selftest.rs",
                            "src/lib/remote.svelte.ts", "src/lib/RemoteSettings.svelte",
                            "src/lib/DecisionCard.svelte", "src/lib/Markdown.svelte",
                            "src/lib/markdown.ts", "src/lib/ArtifactPreview.svelte",
                            "src/lib/FilePreview.svelte", "public/sw.js")):
            return full("Security-sensitive execution, access or rendering boundary changed.")
        if path.startswith("src-tauri/src/store/") and path.endswith(".rs"):
            require("Persistent data or schema changed.",
                    "store.migrations", "rust.integration", "native.build",
                    "frontend.build", "security.review")
        elif path.startswith("src-tauri/src/") and path.endswith(".rs"):
            require("Backend code and its security boundary changed.",
                    "rust.integration", "native.build", "security.review")
        elif (path.startswith("src-tauri/tests/") and path.endswith((".rs", ".py", ".sh"))
              or path.startswith("docs/samples/") and path.endswith(".jsonl")):
            require("Rust tests, fakes or embedded CLI samples changed.",
                    "rust.integration", "security.review")
        elif path.startswith("src/") and path.endswith(".test.ts"):
            require("Frontend test code changed.",
                    "frontend.check", "frontend.test", "security.review")
        elif (path.startswith("src/") and path.endswith((".svelte", ".ts", ".css"))
              or path in ("index.html", "public/icon-256.png", "public/icon-512.png",
                          "public/manifest.webmanifest")):
            require("Client code or assets embedded in the executable changed.",
                    "frontend.build", "native.build", "security.review")
        else:
            return full("Unclassified input requires full verification.")

    # Reverse topological order visits each prerequisite after its dependents.
    for name in reversed(RECIPES):
        if name in reasons:
            require(f"Prerequisite of {name}.", *RECIPES[name].dependencies)
    return reasons


def git(repo, *args, stdin=subprocess.DEVNULL, limit=2 * 1024 * 1024):
    """Read local Git data with a fixed environment and bounded output/time."""
    env = {
        "PATH": os.defpath, "LC_ALL": "C", "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_ALLOW_PROTOCOL": "",
        "GIT_TERMINAL_PROMPT": "0", "GIT_OPTIONAL_LOCKS": "0",
    }
    command = ["git", "--no-pager", "--no-lazy-fetch", "--no-replace-objects",
               "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", *args]
    deadline = time.monotonic() + 3
    data = bytearray()
    with subprocess.Popen(command, cwd=repo, env=env, stdin=stdin,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as proc:
        try:
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not select([proc.stdout], [], [], remaining)[0]:
                    raise Deferred("Git inspection timed out.")
                chunk = os.read(proc.stdout.fileno(), 65536)
                if not chunk:
                    break
                data.extend(chunk)
                if len(data) > limit:
                    raise Deferred("Git data exceeds the inspection limit.")
            if proc.wait(timeout=remaining):
                raise Deferred("Local Git metadata unavailable.")
        finally:
            if proc.poll() is None:
                proc.kill()
    return bytes(data)


def snapshot(repo, revision):
    # NUL framing preserves tabs and newlines. No checkout, files, attributes,
    # diff drivers, rename heuristics, filters or submodule traversal.
    entries = {}
    for record in git(repo, "ls-tree", "-rz", "--full-tree", revision).split(b"\0"):
        if record:
            info, path = record.split(b"\t", 1)
            if path in entries:
                raise Deferred("Ambiguous tree entries.")
            entries[path] = info
    return entries


def verify_blobs(repo, views, width):
    """Read every distinct blob, including unchanged inputs, without a checkout."""
    oids = set()
    for entries in views:
        for info in entries.values():
            mode, kind, oid = info.split()
            if (mode, kind) == (b"160000", b"commit"):
                continue  # Gitlink, not a blob. Never enter a submodule.
            if kind != b"blob" or len(oid) != width or not re.fullmatch(rb"[0-9a-f]+", oid):
                raise Deferred("Unexpected Git tree entry.")
            oids.add(oid)
    if not oids:
        return

    # A bounded in-memory request avoids blocking on simultaneous pipe writes.
    ordered = sorted(oids)
    with os.fdopen(os.memfd_create("council-blob-ids"), "w+b") as request:
        request.write(b"\n".join(ordered) + b"\n")
        request.seek(0)
        data = git(repo, "cat-file", "--batch", stdin=request, limit=16 * 1024 * 1024)

    # Git can exit successfully with a "missing" record. Only accept a complete
    # binary response in request order, with each payload bound to its Git ID.
    pos = 0
    for oid in ordered:
        end = data.find(b"\n", pos, pos + 96)
        prefix = oid + b" blob "
        if end < 0 or not data.startswith(prefix, pos):
            raise Deferred("Required Git blob missing or unreadable.")
        size = data[pos + len(prefix):end]
        if not size.isdigit():
            raise Deferred("Required Git blob missing or unreadable.")
        start = end + 1
        stop = start + int(size)
        if stop >= len(data) or data[stop] != 10:
            raise Deferred("Incomplete Git blob data.")
        obj = hashlib.new("sha1" if width == 40 else "sha256", b"blob " + size + b"\0")
        obj.update(memoryview(data)[start:stop])
        if obj.hexdigest().encode() != oid:
            raise Deferred("Git blob content does not match its ID.")
        pos = stop + 1
    if pos != len(data):
        raise Deferred("Unexpected Git blob data.")


def inspect_revisions(repo, base, head, candidate):
    for label, pin in (("base", base), ("head", head), ("candidate", candidate)):
        if not pin:
            raise Deferred(f"Missing {label} pin.")
        if not re.fullmatch(r"[0-9a-f]{40}([0-9a-f]{24})?", pin) or not int(pin, 16):
            raise Deferred(f"Invalid {label} pin.")

    meta = git(repo, "rev-parse", "--is-shallow-repository", "--show-object-format",
               "--show-prefix").splitlines()
    if meta not in ([b"false", b"sha1", b""], [b"false", b"sha256", b""]):
        raise Deferred("A complete local repository root is required.")
    width = 40 if meta[1] == b"sha1" else 64
    if any(len(pin) != width for pin in (base, head, candidate)):
        raise Deferred("Pins must match the repository object format.")
    for pin in (base, head):
        if git(repo, "cat-file", "-t", pin) != b"commit\n":
            raise Deferred("Base and head must be commits.")
    ancestors = git(repo, "merge-base", "--all", base, head).split()
    if len(ancestors) != 1:
        raise Deferred("A unique common ancestor is required.")
    ancestor = ancestors[0].decode("ascii")
    kind = git(repo, "cat-file", "-t", candidate)
    if kind == b"commit\n":
        if candidate == head:
            if ancestor != base:
                raise Deferred("Head alone does not integrate the base.")
        else:
            parents = git(repo, "rev-list", "-1", "--parents", candidate).decode().split()
            if parents != [candidate, base, head]:
                raise Deferred("Candidate parents do not match base and head.")
        tree = git(repo, "rev-parse", "--verify", candidate + "^{tree}").decode().strip()
    elif kind == b"tree\n":
        # The trusted caller owns provenance for an explicit integration tree.
        tree = candidate
    else:
        raise Deferred("Candidate must be a tree or commit.")

    views = {pin: snapshot(repo, pin) for pin in dict.fromkeys((base, head, ancestor, tree))}
    verify_blobs(repo, views.values(), width)
    comparisons = [(views[base], views[head]), (views[ancestor], views[head]),
                   (views[base], views[tree])]
    return tree, select_snapshots(comparisons, diverged=ancestor != base), views[tree]


def select_snapshots(comparisons, *, diverged=False):
    changed = set()
    structural = False
    for left, right in comparisons:
        for path in left.keys() | right.keys():
            if left.get(path) == right.get(path):
                continue
            if (path not in left or path not in right
                    or left[path][:6] != right[path][:6]
                    or not left[path].startswith((b"100644 blob ", b"100755 blob "))
                    or (left[path].startswith(b"100755 ")
                        and (path.startswith(b"docs/") or path.endswith(b".md")))
                    or not re.fullmatch(rb"[a-zA-Z0-9_./@-]+", path)):
                structural = True
            else:
                changed.add(path.decode("ascii"))
    return select_checks(changed, diverged=diverged, structural=structural)


PROFILE_KEYS = ("environment", "toolchain", "dependencies")


def pinned_digest(name, value):
    if not value or not re.fullmatch("sha256:[0-9a-f]{64}", value) or not int(value[7:], 16):
        raise Deferred(f"Missing or invalid {name} digest.")
    return value


# The only reviewed programs for this projection. A later generator may
# read additional files even when its own blob is unchanged across two runs.
DISPATCH_GENERATORS = {
    "898b4a067a30c50b171911ffffec7917ea935ac8835d27d03b67fd08e8d6c6ee",  # 6100034d
    "aeadff6ed47dd9a2707e47b9fc519b27bdf61c18bc9770a5e8c9bcf1bdba017c",  # ae45653d
}


def dispatch_key(repo, entries, policy, profile):
    """Compare only the standalone generator check on isolated raw inputs."""
    recipe = RECIPES["remote.dispatch"]
    if (recipe.argv != ("python3", "-I", "-B", "scripts/gen-remote-dispatch.py", "--check")
            or recipe.cwd != "." or recipe.dependencies or recipe.inputs != REMOTE):
        return None
    if any(not info.startswith((b"100644 blob ", b"100755 blob "))
           or path.split(b"/")[-1] == b".gitattributes"
           for path, info in entries.items()):
        return None
    files = {}
    for path in REMOTE:
        info = entries.get(path.encode(), b"")
        if not info.startswith(b"100644 blob "):
            return None
        oid = info.split()[2].decode("ascii")
        raw = git(repo, "cat-file", "blob", oid)
        content = hashlib.sha256(raw).hexdigest()
        if path == REMOTE[0] and content not in DISPATCH_GENERATORS:
            return None
        files[path] = {"mode": "100644", "sha256": content}
    source = {"scope": "council.dispatch.v1", "repository": REPOSITORY, "files": files}
    return digest(inputs_for("remote.dispatch", source, policy, profile, {}))


def advisory(repo, tree, entries, plan, profile):
    """Separate local diagnostic. Never feed these keys into a v1 plan or result."""
    required = [check["check_id"] for check in plan["required_checks"]]
    keys = {}
    if "remote.dispatch" in required:
        key = dispatch_key(repo, entries, plan["policy_revision"], profile)
        if key is not None:
            keys["remote.dispatch"] = key
    return {
        "advisory_only": True,
        "aggregate": digest({"plan": plan, "git_tree": tree, "profile": profile}),
        "integration_candidate": plan["integration_candidate"],
        "git_tree": tree,
        "required_checks": required,
        "independent_input_keys": keys,
    }


class Parser(argparse.ArgumentParser):
    def error(self, message):
        # Do not echo invalid (possibly candidate-controlled) argument strings.
        raise Deferred("Invalid command arguments.")


def parse_args(argv):
    parser = Parser(description=__doc__, allow_abbrev=False)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("recipes", help="describe fixed recipes without running them")
    for command, help_text in (("plan", "emit a v1 plan"),
                               ("advisory", "compare component inputs outside v1")):
        sub = commands.add_parser(command, allow_abbrev=False, help=help_text)
        sub.add_argument("--repo", action="append", help="trusted local Council repository root")
        for name in ("base", "head", "candidate", "policy-revision", *PROFILE_KEYS):
            sub.add_argument("--" + name, action="append", metavar="PIN")
    return parser.parse_args(argv)


def main(argv=None):
    def pin(name):
        values = getattr(args, name)
        if values and len(values) != 1:
            raise Deferred("Ambiguous input pins.")
        return values[0] if values else None

    required = list(RECIPES)
    try:
        args = parse_args(argv)
        if args.command == "recipes":
            print(json.dumps({k: asdict(v) for k, v in RECIPES.items()}, indent=2))
            return 0
        base, head, candidate = pin("base"), pin("head"), pin("candidate")
        repo = pin("repo") or "."
        tree, reasons, entries = inspect_revisions(repo, base, head, candidate)
        policy = pinned_digest("policy revision", pin("policy_revision"))
        required = [name for name in RECIPES if name in reasons]
        profile = {name: pinned_digest(name, pin(name)) for name in PROFILE_KEYS}
        document = _plan(base, head, candidate, tree, policy, profile, reasons)
        if args.command == "advisory":
            document = advisory(repo, tree, entries, document, profile)
    except Deferred as exc:
        reason = str(exc)
    except (OSError, ValueError, subprocess.SubprocessError):
        reason = "Could not inspect local Git metadata."
    else:
        print(json.dumps(document, indent=2))
        return 0
    print(json.dumps({"deferred": True, "reason": reason,
                      "required_checks": required}, indent=2), file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
