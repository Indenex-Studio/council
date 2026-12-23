"""Run standalone Rust regressions with one offline Cargo build."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TEMPLATE = HERE.parent / "eligibility-review"
BASE = "0e74c4c0c7287741630ca1b7b5e24acfdaf5ff79"
PINS = {
    "cloud_review_2": "bb87ce59476be775a6ddbf643e16c337b791c9ad",
    "impact_2": "dbbe2d50de320f2986beb1790d6a59544782ee72",
    "impact_3": "d4327862158bfb9ce0d96c4166c3510b26dc6af2",
    "impact_5": "4b5632bc6396c149e8291de69500aa604f411e6f",
    "impact_6": "a8694850ced941c68b2ad2be2257c093ea4d396b",
    "impact_8": "a94ccafef00d3eb2d2bb7308c95ed781059d6837",
}
EXPECTED = {
    "cloud_review_2": {"terminal_advisory_without_a_matching_push_revokes_the_handoff"},
    "impact_2": {
        "impact_2_build_and_dev_paths_propagate_to_the_consumer",
        "impact_2_target_conditions_discard_partial_edges_and_retain_all_roots",
    },
    "impact_3": {"impact_3_cargo_shared_changes_override_member_impact"},
    "impact_5": {
        "npm_workspace_star_version_resolves_for_literal_members",
        "npm_workspace_globs_fail_even_with_matching_packages",
        "npm_workspace_membership_must_have_one_owner",
        "npm_workspace_build_script_makes_parent_ownership_ambiguous",
    },
    "impact_6": {
        "npm_optional_peer_and_dev_dependencies_propagate_to_consumers_only",
        "npm_uncertainty_discards_even_resolved_edges",
    },
    "impact_8": {"impact_8_go_workspace_does_not_hide_an_enclosing_module"},
}


def git(*args):
    return subprocess.run(
        ["git", "--no-lazy-fetch", "--no-replace-objects", *args],
        cwd=ROOT, stdout=subprocess.PIPE, check=True, timeout=15,
    ).stdout


def materialize(scratch):
    sources = scratch / "scripts/verification/regressions"
    sources.mkdir(parents=True)
    for name, revision in PINS.items():
        path = f"scripts/verification/regressions/{name}.rs"
        diff = git(
            "diff-tree", "-r", "--no-renames", "--no-abbrev", "--raw", BASE, revision, "--"
        ).decode()
        addition = r":000000 100644 0{40} ([0-9a-f]{40}) A\t" + re.escape(path) + "\n"
        match = re.fullmatch(addition, diff)
        if not match:
            raise ValueError(f"{revision} must add only {path} relative to {BASE}")
        (scratch / path).write_bytes(git("cat-file", "blob", match[1]))
    return sources


def discover(sources):
    targets = {}
    for path in sorted(sources.glob("*.rs")):
        if path.is_symlink() or not path.is_file() or not re.fullmatch("[a-z][a-z0-9_]*", path.stem):
            raise ValueError(f"invalid regression source: {path}")
        targets[path.stem] = path
    missing = EXPECTED.keys() - targets.keys()
    if missing:
        files = ", ".join(f"{name}.rs" for name in sorted(missing))
        raise ValueError(f"missing regressions in {sources}: {files} (see --from-pins)")
    return targets


def generate(scratch, targets):
    # Preserve the #[path] imports in both the template and the pinned files.
    optimization = Path("src-tauri/src/optimization")
    (scratch / optimization).parent.mkdir(parents=True)
    (scratch / optimization).symlink_to(ROOT / optimization)
    package = scratch / TEMPLATE.relative_to(ROOT)
    package.mkdir(parents=True)
    for filename in ("Cargo.toml", "Cargo.lock", "harness.rs"):
        shutil.copyfile(TEMPLATE / filename, package / filename)
    with (package / "Cargo.toml").open("a", encoding="utf-8") as manifest:
        for name, source in targets.items():
            path = json.dumps(str(source.resolve()), ensure_ascii=False)
            manifest.write(f'\n[[test]]\nname = "{name}"\npath = {path}\n')
    return package


def check_status(result, label):
    if result.returncode in (124, 137):
        raise ValueError(f"{label} timed out or was killed")
    if result.returncode:
        raise ValueError(f"{label} failed (exit {result.returncode})")


def build(package, targets):
    # Ask Cargo for the executables instead of guessing hashed filenames.
    result = subprocess.run(
        ["timeout", "-k", "5s", "300s", "cargo", "test", "--locked", "--offline",
         "-j1", "--target-dir", "target", "--test", "*", "--no-run",
         "--message-format=json-render-diagnostics"],
        cwd=package, stdout=subprocess.PIPE, text=True,
        env=dict(os.environ, RUSTUP_AUTO_INSTALL="0", CARGO_PROFILE_TEST_DEBUG="0",
                 CARGO_INCREMENTAL="0"),
    )
    check_status(result, "offline Cargo build")
    binaries = {}
    for line in result.stdout.splitlines():
        event = json.loads(line)
        if event["reason"] != "compiler-artifact" or event["target"]["kind"] != ["test"]:
            continue
        name = event["target"]["name"]
        if not event.get("executable") or name in binaries:
            raise ValueError(f"expected one test executable for {name}")
        binary = Path(event["executable"]).resolve()
        if not binary.is_relative_to(package / "target"):
            raise ValueError(f"unexpected test executable for {name}: {binary}")
        binaries[name] = binary
    if binaries.keys() != targets.keys():
        raise ValueError(f"Cargo test target mismatch: {sorted(targets.keys() ^ binaries.keys())}")
    return binaries


def run_target(package, name, binary):
    print(f"Running {name}.rs", flush=True)
    # Imported modules include their own tests, even in an empty target.
    result = subprocess.run(
        ["timeout", "-k", "5s", "30s", binary, "--test-threads=1",
         "--format=pretty", "--color=never", "--skip", "::"],
        cwd=package, stdout=subprocess.PIPE, text=True,
    )
    print(result.stdout, end="", flush=True)
    check_status(result, f"{name}.rs")
    passed = set(re.findall(r"^test (\w+)(?: - should panic)? \.\.\. ok$", result.stdout, re.M))
    if not passed:
        raise ValueError(f"{name}.rs: zero passing top-level regression tests")
    missing = EXPECTED.get(name, set()) - passed
    if missing:
        raise ValueError(f"{name}.rs: missing passing tests: {', '.join(sorted(missing))}")
    return len(passed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--from-pins", action="store_true", help="use only reviewed local Git blobs")
    parser.add_argument("--plan", action="store_true", help="generate and list targets without Cargo")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="council-regressions-") as directory:
        scratch = Path(directory).resolve()
        targets = discover(materialize(scratch) if args.from_pins else HERE)
        package = generate(scratch, targets)
        print("Regression targets:", ", ".join(targets), flush=True)
        if args.plan:
            print("Plan only. No Rust tests ran.")
            return
        tools = ("cargo", "rustc", "cc", "ar", "timeout")
        missing = [tool for tool in tools if not shutil.which(tool)]
        if missing:
            raise ValueError("missing tools: " + ", ".join(missing))
        binaries = build(package, targets)
        total = sum(run_target(package, name, binaries[name]) for name in targets)
        print(f"Passed {total} regressions across {len(targets)} targets.")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"regressions: {error}")
