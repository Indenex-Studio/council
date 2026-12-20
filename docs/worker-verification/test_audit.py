"""Offline checks of the T215 documentation snapshot. No sibling code is run."""

from datetime import datetime
import json
import os
from pathlib import Path
import re
import subprocess
import unittest


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BASE = "6100034d5ae56d49ed46d9d32964db4b0dc84d05"
V1 = "8190d326fa1348724210f754a79a8094839ee63b"
OLD = "34b3b5a9440ffba50761a0fc9e416a100e2837d1"
STUDIO = "https://github.com/Indenex-Studio/council/"


def git(*args):
    return subprocess.check_output(
        ["git", "--no-lazy-fetch", "--no-replace-objects", *args],
        cwd=ROOT, timeout=3, stdin=subprocess.DEVNULL,
        env={"PATH": os.defpath, "GIT_ALLOW_PROTOCOL": "", "GIT_OPTIONAL_LOCKS": "0",
             "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull},
    )


def blob(path, pin=BASE):
    return git("cat-file", "blob", f"{pin}:{path}")


def doc(name):
    return (HERE / name).read_text(encoding="utf-8")


class Audit(unittest.TestCase):
    def test_links_and_pins(self):
        self.assertIn(BASE, doc("README.md"))
        actions = set()
        for page in HERE.glob("*.md"):
            for link in re.findall(r"\]\(([^)]+)\)", doc(page.name)):
                with self.subTest(page=page.name, link=link):
                    if not link.startswith(STUDIO):
                        target = (HERE / link).resolve()
                        self.assertTrue(target.is_relative_to(ROOT) and target.is_file())
                        if not target.is_relative_to(HERE):
                            self.assertEqual(git("cat-file", "-t", f"{BASE}:{target.relative_to(ROOT)}"),
                                             b"blob\n")
                        continue
                    route = link.removeprefix(STUDIO)
                    if route.startswith("actions/"):
                        actions.add(route)
                        continue
                    match = re.fullmatch(r"(commit|blob)/([0-9a-f]{40})(?:/([\w./-]+))?", route)
                    self.assertIsNotNone(match)
                    kind, pin, path = match.groups()
                    self.assertEqual(git("cat-file", "-t", pin), b"commit\n")
                    self.assertEqual(kind == "blob", bool(path))
                    if path:
                        self.assertEqual(git("cat-file", "-t", f"{pin}:{path}"), b"blob\n")
                        if path.startswith("docs/verification/v1/"):
                            self.assertEqual(pin, V1)
        # Frozen IDs from the read-only audit. No API calls in the tests.
        self.assertEqual(actions, {"actions/runs/" + suffix for suffix in (
            "50235603233", "50235603233/job/154935740729",
            "50543414880", "50543414880/job/155956141764",
            "50578308954", "50579438247")})

    def test_release_path(self):
        files = git("ls-tree", "-r", "--name-only", BASE, ".github/workflows").splitlines()
        self.assertEqual(files, [b".github/workflows/release.yml"])
        workflow = blob(files[0].decode()).decode()
        trigger = workflow.split("\non:\n")[1].split("\npermissions:")[0]
        self.assertEqual(trigger.strip(), 'push:\n    tags: ["v*"]')
        steps = ["npm ci", "cargo test --lib", "npx tauri build --no-bundle",
                 "npx tauri signer sign", "gh release create"]
        offsets = [workflow.index(step) for step in steps]
        self.assertEqual(offsets, sorted(offsets))
        self.assertNotIn("continue-on-error", workflow)
        self.assertIn("github.repository", workflow)
        config = json.loads(blob("src-tauri/tauri.conf.json"))
        self.assertEqual(config["build"]["beforeBuildCommand"], "npm run build")
        self.assertEqual(json.loads(blob("package.json"))["scripts"]["build"], "vite build")
        self.assertIn(b'repo="Indenex/council"', blob("scripts/install.sh"))
        self.assertEqual(config["plugins"]["updater"]["endpoints"],
                         ["https://github.com/Indenex/council/releases/latest/download/latest.json"])

    def test_elapsed_seconds(self):
        rows = re.findall(r"\| (\d{4}-\d\d-\d\d) \| ([\d:]+) \| ([\d:]+) \| (\d+) \|",
                          doc("audit.md"))
        self.assertEqual(len(rows), 9)
        for date, start, end, seconds in rows:
            delta = datetime.fromisoformat(f"{date} {end}") - datetime.fromisoformat(f"{date} {start}")
            self.assertEqual(delta.total_seconds(), int(seconds))
        self.assertIn(f"The {int(rows[5][3]) + int(rows[6][3])} seconds", doc("audit.md"))

    def test_v1_examples(self):
        folder = "docs/verification/v1/examples"
        for name in ("plan", "result", "decision"):
            path = f"{folder}/{name}.json"
            self.assertEqual(blob(path, V1), blob(path, OLD))
        plan, result, decision = (json.loads(blob(f"{folder}/{name}.json", V1))
                                  for name in ("plan", "result", "decision"))
        for field in ("repository", "source_revision", "base_revision",
                      "integration_candidate", "policy_revision", "schema_version"):
            self.assertEqual(result[field], plan[field])
            self.assertEqual(decision[field], plan[field])
        self.assertEqual(result["outcome"], "passed")
        self.assertEqual(decision["status"], "requires_verification")
        self.assertEqual(decision["missing"], [result["check_id"]])
        self.assertEqual(decision["reused"], [])

    def test_adapter_candidate_and_deferral(self):
        match = re.search(r"/blob/([a-f0-9]{40})/scripts/verification/council/README.md",
                          doc("architecture.md"))
        self.assertIsNotNone(match)
        pin = match.group(1)
        folder = "scripts/verification/council/examples"
        plan = json.loads(blob(f"{folder}/plan.json", pin))
        deferred = json.loads(blob(f"{folder}/deferred.json", pin))
        self.assertEqual(plan["repository"], "Indenex-Studio/council")
        self.assertEqual(plan["integration_candidate"], BASE)
        self.assertEqual(git("rev-list", "-1", "--parents", BASE).decode().split(),
                         [BASE, plan["base_revision"], plan["source_revision"]])
        ids = [check["check_id"] for check in plan["required_checks"]]
        self.assertEqual(len(ids), 10)
        self.assertEqual(len(set(ids)), len(ids))
        for i, check in enumerate(plan["required_checks"]):
            self.assertTrue(set(check["dependencies"]).issubset(ids[:i]))
        self.assertTrue(deferred["deferred"])
        self.assertNotIn("integration_candidate", deferred)
        self.assertEqual(deferred["required_checks"], ids)

    def test_immutable_read_count(self):
        reader = blob("src-tauri/src/github/review.rs").decode()
        self.assertIn("const PAGE_SIZE: usize = 5;", reader)
        self.assertIn("const FILE_CHUNK: usize = 12_000;", reader)
        files = git("diff-tree", "-r", "--name-only", "--no-renames", f"{BASE}^1", BASE).splitlines()
        self.assertEqual(len(files), 11)
        pages = (len(files) + 4) // 5
        chunks = unique_bytes = repeated_bytes = 0
        for path in files:
            data = blob(path.decode())
            data.decode("utf-8")
            self.assertTrue(0 < len(data) <= 1_048_576 and b"\0" not in data)
            unique_bytes += len(data)
            offset = 0
            while offset < len(data):
                end = min(offset + 12_000, len(data))
                while end < len(data) and data[end] & 0xC0 == 0x80:
                    end -= 1
                if offset:
                    repeated_bytes += len(data)
                chunks += 1
                offset = end
        total = pages + chunks
        distinct = 1 + len(files)
        report = doc("decisions.md")
        self.assertIn(f"| Comparison | {len(files)} files | {pages} | 1 | {pages-1} |", report)
        self.assertIn(f"| Text contents | {unique_bytes:,} bytes | {chunks} | {len(files)} | "
                      f"{chunks-len(files)} |", report)
        self.assertIn(f"| Total | | {total} | {distinct} | {total-distinct} |", report)
        self.assertIn(f"{unique_bytes + repeated_bytes:,} decoded bytes", report)
        self.assertIn(f"{repeated_bytes:,} repeated bytes", report)


if __name__ == "__main__":
    unittest.main()
