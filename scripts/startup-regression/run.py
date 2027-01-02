#!/usr/bin/env python3
"""Run the start-up scenarios against one launcher. See README.md.

  run.py --rev COMMIT            the launcher, install.sh and dialog as they are in that commit
  run.py --launcher FILE         one launcher file
  run.py --tree FOLDER           the same from a folder, for an integration that isn't committed
  run.py --control old|reference the 0.1.69 menu entry, or the smallest launcher that passes

Exit code 0: every scenario passed. 1: one failed. 2: not known (nothing to test, not a cloud container, or
the fixture can't answer something the launcher asks)."""
import argparse
import json
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace

sys.dont_write_bytecode = True  # leave no compiled files in the checkout
import fakehost  # noqa: E402
import scenarios  # noqa: E402

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
WINDOW = HERE / "controls/window.py"
CONTROLS = {"old": HERE / "controls/old_flow.py", "reference": HERE / "controls/reference.py"}


def one(name, function, target, bounds, package=None, real_distrobox=None, council=None, dialog=None):
    """Judge one scenario. An error in the scenario itself is never a pass."""
    made, began = [], time.monotonic()

    def new(**state):
        made.append(fakehost.Host(target, real_distrobox=real_distrobox, real_dialog=dialog, **state))
        made[-1].package, made[-1].council = package, council
        return made[-1]
    error = None
    try:
        function(new, bounds)
    except Exception as e:  # noqa: BLE001 - reported as not known
        error = f"{type(e).__name__}: {e}"
    finally:
        h = made[0] if made else None
        result = {"scenario": name, "seconds": round(time.monotonic() - began, 1), "failed": [list(p) for p in h.problems] if h else [],
                  "notes": h.notes if h else [], "gaps": sorted(set(h.gaps)) if h else [], "error": error}
        if h and result["failed"]:
            result["calls"] = [" ".join([c["program"], *c["args"]])[:200] for c in h.calls()[-12:]]
            result["output"] = "\n".join(p.out.read_text(errors="replace")[-600:] for p in h.procs if hasattr(p, "out"))[-1500:]
        if h:
            result["windows"] = [{k: w[k] for k in ("heading", "body", "rows")} for w in h.windows()]
            result["logs"] = [d["text"] for d in h.dialogs()][:1]
        for m in made:
            m.close()
    result["verdict"] = "UNKNOWN" if error or result["gaps"] else "FAIL" if result["failed"] else "PASS"
    return result


def run(target, bounds, only=None, package=None, council=None, real_distrobox=None, dialog=None, jobs=10, tell=lambda r: None):
    chosen = {**scenarios.ALL, **(scenarios.PACKAGING if council else {})}
    if real_distrobox:  # that one is a shell script itself, so it never gets a path that a shell would interpret
        chosen.pop("odd_characters_are_never_a_command")
    if only:
        chosen = {n: f for n, f in chosen.items() if n in only}
    if fakehost.scratch():
        sys.exit(print(fakehost.scratch(), file=sys.stderr) or 2)
    fakehost.app_binary()
    # Those that count processes or megabytes go alone, so that the machine's load doesn't decide them.
    alone = [n for n in chosen if n in ("many_workers_and_helpers", "logs_rotate")]
    results = {}

    def judge(name):
        results[name] = one(name, chosen[name], target, bounds, package, real_distrobox, council, dialog)
        tell(results[name])
    with ThreadPoolExecutor(jobs) as pool:
        list(pool.map(judge, [n for n in chosen if n not in alone]))
    for name in alone:
        judge(name)
    return [results[n] for n in chosen]


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True)


def checkout(rev, folder):
    """The packaged files as they are in one commit: (commit, tree, folder)."""
    commit = git("rev-parse", "--verify", f"{rev}^{{commit}}").stdout.decode().strip()
    (folder / "scripts").mkdir()
    for path in git("ls-tree", "--name-only", commit, "scripts/").stdout.decode().split():
        if Path(path).name == "install.sh" or Path(path).name.startswith("council-") and path.endswith(".py"):
            (folder / path).write_bytes(git("show", f"{commit}:{path}").stdout)
    return commit, git("rev-parse", f"{commit}^{{tree}}").stdout.decode().strip()


def say(r):
    words = "; ".join([*r["notes"], *(f"{n}: {d}" if d else n for n, d in r["failed"]), *(f"not modelled: {g}" for g in r["gaps"]), *([r["error"]] if r["error"] else [])])
    print(f"{r['verdict']:7} {r['scenario']} ({r['seconds']} s) {words[:700]}", flush=True)


def packaging_line(results):
    """Coverage by what ran, not by what was asked for."""
    ran = [r for r in results if r["scenario"] in scenarios.PACKAGING]
    if not ran:
        return "Packaging NOT TESTED."
    return f"Packaging: {len(ran)} of {len(scenarios.PACKAGING)} scenarios ran, {sum(r['verdict'] == 'PASS' for r in ran)} passed."


def report(about, control, a, results, counts, dialog=None):
    kind = "Stand-in control. This says something about the suite, nothing about the launcher." if control else "Real launcher on a synthetic host."
    rows = [f"| {r['scenario']} | {r['verdict']} | {r['seconds']} | "
            + "; ".join([*r["notes"], *(f"**{n}**" for n in dict.fromkeys(n for n, _ in r["failed"])), *r["gaps"], *([r["error"]] if r["error"] else [])]).replace("|", "/").replace("\n", " ")
            + " |" for r in results]
    return "\n".join([f"# {about}", "", kind, "", f"Limits: open {a.open:g} s, fail {a.fail:g} s. Real distrobox script: {'yes' if a.real_distrobox else 'no'}. "
                      f"Real failure window program: {'no, so what it says is not judged' if not dialog else 'a control' if control else 'yes'}. "
                      + packaging_line(results) + " "
                      + ", ".join(f"{n} {v}" for v, n in counts.items()) + ".", "", "| Scenario | Result | Seconds | Notes and failed checks |", "|---|---|---|---|", *rows, ""])


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    what = p.add_mutually_exclusive_group(required=True)
    what.add_argument("--rev")
    what.add_argument("--tree", type=Path, help="a folder with an integration that isn't committed")
    what.add_argument("--launcher", type=Path)
    what.add_argument("--control", choices=CONTROLS)
    p.add_argument("--open", type=float, default=30, help="seconds until Council must be open")
    p.add_argument("--fail", type=float, default=150, help="seconds until the user must be told")
    p.add_argument("--only", nargs="+", metavar="SCENARIO", choices=[*scenarios.ALL, *scenarios.PACKAGING])
    p.add_argument("--council", type=Path, help="with --rev or --tree: Council as built from it, to test installing and the menu entry")
    p.add_argument("--real-distrobox", type=Path, help="folder with a distribution's own distrobox scripts")
    p.add_argument("--dialog", type=Path, help="the real failure window program: its words and buttons go to a stand-in for kdialog. "
                   "Without it, the one that is in the commit or folder, if there is one")
    p.add_argument("--json", type=Path)
    p.add_argument("--report", type=Path, help="write the results as a Markdown table")
    p.add_argument("--jobs", type=int, default=10)
    a = p.parse_args()
    if not fakehost.cloud():
        sys.exit(print("Only in a cloud container, never on the user's computers.", file=sys.stderr) or 2)
    with tempfile.TemporaryDirectory(prefix="council-startup-package-") as folder:
        package, about = None, str(a.tree or a.launcher or a.control)
        target = a.launcher or CONTROLS.get(a.control)
        if a.rev:
            package = Path(folder)
            commit, tree = checkout(a.rev, package)
            about = f"commit {commit}, tree {tree}"
            target = package / "scripts/council-launcher.py"
        if a.tree:
            package, target = a.tree.resolve(), a.tree.resolve() / "scripts/council-launcher.py"
        window = package and package / "scripts/council-startup-dialog.py"
        dialog = a.dialog or (window if window and window.is_file() else WINDOW if a.control == "reference" else None)
        if a.council and not (package and a.council.is_file()):
            p.error("--council is a file and needs --rev or --tree")
        if not a.council and set(a.only or ()) & set(scenarios.PACKAGING):
            p.error("packaging scenarios need --council")
        if not target.is_file():
            sys.exit(print(f"No scripts/council-launcher.py in {about}: nothing to test.", file=sys.stderr) or 2)
        print(f"Testing {about}", flush=True)
        results = run(target, SimpleNamespace(open=a.open, fail=a.fail), a.only, package, a.council and a.council.resolve(),
                      a.real_distrobox, dialog, a.jobs, say)
    counts = {v: sum(r["verdict"] == v for r in results) for v in ("PASS", "FAIL", "UNKNOWN")}
    print(", ".join(f"{n} {v}" for v, n in counts.items()))
    packaged = packaging_line(results)
    print(packaged)
    if a.json:
        a.json.write_text(json.dumps({"about": about, "open": a.open, "fail": a.fail, "counts": counts, "packaging": packaged, "results": results}, indent=1) + "\n")
    if a.report:
        a.report.write_text(report(about, a.control, a, results, counts, dialog))
    return 1 if counts["FAIL"] else 2 if counts["UNKNOWN"] or not results else 0


if __name__ == "__main__":
    sys.exit(main())
