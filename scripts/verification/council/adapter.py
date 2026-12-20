"""Council shadow planner for Verification v1. Only Git metadata is inspected."""

from dataclasses import asdict, dataclass
import hashlib
import json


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
