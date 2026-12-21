"""Offline checks for inputs.affected. Pure path strings, plus a read-only scan of this checkout.

    python3 -EsB -m unittest discover -s scripts/verification/council_pilot -p 'test_inputs.py' -v
"""
import os
from pathlib import Path
import re
import unittest

import inputs
from inputs import ALL, ENVIRONMENT, FRONTEND, RUST, TYPES, affected, classify

ROOT = Path(__file__).resolve().parents[3]
EVERY = set(ALL)
SKIP_DIRS = {"node_modules", "target", "dist", "gen", ".git"}


def tracked_like():
    """Files of the checkout, minus build output. Read-only; no git needed."""
    out = []
    for folder, dirs, files in os.walk(ROOT):
        dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
        rel = Path(folder).relative_to(ROOT)
        out += [(rel / f).as_posix() for f in sorted(files) if not f.endswith(".pyc")]
    return [p for p in out if "__pycache__" not in p]


class Narrowing(unittest.TestCase):
    def test_single_recipe_cases(self):
        cases = {
            "src-tauri/src/verify/lanes.rs": {RUST},
            "src-tauri/src/projects/tests/dispatch_tests.rs": {RUST},
            "src-tauri/tests/integration.rs": {RUST},
            "src-tauri/tests/fakes/fake_gh.sh": {RUST},
            "src-tauri/tests/fakes/fake_routed.py": {RUST},
            "docs/samples/codex-chat.jsonl": {RUST},
            "scripts/gen-remote-dispatch.py": {RUST},
            "src/App.svelte": {FRONTEND, TYPES},
            "src/lib/api.svelte.ts": {FRONTEND, TYPES},
            "src/lib/optimization/Dashboard.mounted.test.ts": {FRONTEND, TYPES},
            "src/app.css": {FRONTEND, TYPES},
            "src/vite-env.d.ts": {FRONTEND, TYPES},
            "index.html": {FRONTEND},
            "public/sw.js": {FRONTEND},
            "public/icon-256.png": {FRONTEND},
            "scripts/verification/environment/preflight.py": {ENVIRONMENT},
            "scripts/verification/environment/CLAIMS.md": {ENVIRONMENT},
        }
        for path, want in cases.items():
            self.assertEqual(affected([path]), want, path)

    def test_prose_needs_no_recipe(self):
        self.assertEqual(affected(["README.md"]), set())
        self.assertEqual(affected(["docs/verification.md", "docs/PLAN.md"]), set())
        # Only the exact places audited: other markdown is unknown.
        for path in ("docs/samples/notes.md", "docs/deep/x.md", "CLAUDE.md", "AGENTS.md",
                     "scripts/arrival/README.md", "src-tauri/README.md", "docs/x.txt"):
            self.assertEqual(affected([path]), EVERY, path)

    def test_same_answer_paths_and_prose_stay_narrow(self):
        self.assertEqual(affected(["src/main.ts", "src/App.svelte", "src/app.css"]), {FRONTEND, TYPES})
        self.assertEqual(affected(["src-tauri/src/lib.rs", "docs/samples/claude-chat.jsonl",
                                   "src-tauri/tests/fakes/fake_gh.sh", "scripts/gen-remote-dispatch.py"]), {RUST})
        self.assertEqual(affected(["README.md", "scripts/verification/environment/claims.py"]), {ENVIRONMENT})
        self.assertEqual(affected(["docs/PLAN.md", "src/main.ts", "README.md"]), {FRONTEND, TYPES})
        self.assertEqual(affected(["src/main.ts"] * 3), {FRONTEND, TYPES})

    def test_mixed_changes_are_all(self):
        for paths in (["src/main.ts", "src-tauri/src/lib.rs"],
                      ["src-tauri/src/lib.rs", "src/main.ts"],
                      ["public/sw.js", "docs/samples/claude-chat.jsonl"],
                      ["index.html", "src/main.ts"],
                      ["src/main.ts", "scripts/verification/environment/claims.py"],
                      ["src-tauri/src/lib.rs", "scripts/verification/environment/claims.py"],
                      ["src-tauri/src/optimization/t199.mock.plan.json", "src-tauri/src/lib.rs"],
                      ["src-tauri/src/optimization/t199.mock.plan.json", "src/main.ts"],
                      ["README.md", "src/main.ts", "src-tauri/src/lib.rs"],
                      ["src/main.ts", "src-tauri/src/lib.rs", "scripts/verification/environment/claims.py"]):
            self.assertEqual(affected(paths), EVERY, paths)

    def test_rename_and_delete_use_both_sides(self):
        # A rename is reported as its old and its new path; a delete as its path.
        self.assertEqual(affected(["docs/notes.md", "src/lib/notes.ts"]), {FRONTEND, TYPES})
        self.assertEqual(affected(["src/lib/a.ts", "src/views/a.ts"]), {FRONTEND, TYPES})
        self.assertEqual(affected(["src/lib/a.ts", "src-tauri/src/a.rs"]), EVERY)
        self.assertEqual(affected(["src-tauri/src/a.rs", "scripts/a.rs"]), EVERY)
        self.assertEqual(affected(["docs/old.md", "old.md"]), EVERY)
        self.assertEqual(affected(["docs/samples/codex-chat.jsonl"]), {RUST})

    def test_returns_a_fresh_set(self):
        got = affected(["package.json"])
        got.clear()
        self.assertEqual(affected(["package.json"]), EVERY)
        self.assertEqual(ALL, {RUST, FRONTEND, TYPES, ENVIRONMENT})


class Transitive(unittest.TestCase):
    def test_cross_language_inputs(self):
        # Recorded snapshots that Rust includes and front-end tests import: generated, so all.
        for name in ("desktop.snapshot.json", "routing.snapshot.json", "mixed-project.snapshot.json",
                     "evidence.snapshot.json", "scheduling.snapshot.json", "verification.snapshot.json"):
            self.assertEqual(affected([f"src-tauri/src/optimization/{name}"]), EVERY, name)
        # A hand-written Rust fixture is still reachable from front-end imports.
        self.assertEqual(affected(["src-tauri/src/optimization/t199.mock.plan.json"]), {RUST, FRONTEND, TYPES})
        # commands.rs feeds the dispatch generator, checked inside the Rust tests.
        self.assertEqual(affected(["src-tauri/src/commands.rs"]), {RUST})
        # The generated file itself.
        self.assertEqual(affected(["src-tauri/src/remote/dispatch.rs"]), EVERY)

    def test_npm_reaches_rust(self):
        # protocol.rs includes node_modules/mermaid, so the npm manifests are Rust inputs too.
        for path in ("package.json", "package-lock.json", "node_modules/mermaid/dist/mermaid.min.js"):
            self.assertIn(RUST, affected([path]), path)
            self.assertEqual(affected([path]), EVERY, path)

    def test_tauri_and_build_inputs(self):
        for path in ("src-tauri/build.rs", "src-tauri/tauri.conf.json", "src-tauri/capabilities/main.json",
                     "src-tauri/icons/icon.png", "src-tauri/icons/council.svg", "src-tauri/Cargo.toml",
                     "src-tauri/Cargo.lock", "src-tauri/rust-toolchain.toml", "rust-toolchain",
                     "src-tauri/.cargo/config.toml", "src-tauri/src/build.rs", "src-tauri/src/x/Cargo.toml"):
            self.assertEqual(affected([path]), EVERY, path)

    def test_one_wide_path_decides(self):
        narrow = ["README.md", "src/main.ts", "src-tauri/src/lib.rs"]
        for wide in ("vite.config.ts", "scripts/release.sh", "", "src/../x"):
            self.assertEqual(affected(narrow + [wide]), EVERY, wide)
            self.assertEqual(affected([wide] + narrow), EVERY, wide)


class Everything(unittest.TestCase):
    def test_shared_tooling_config_and_ci(self):
        for path in ("tsconfig.json", "vite.config.ts", "vitest.config.ts", "svelte.config.js",
                     ".gitignore", ".gitattributes", ".npmrc", ".nvmrc", ".claude/launch.json",
                     ".github/workflows/main.yml", ".github/workflows/release.yml",
                     ".github/actions/setup/action.yml", "src/tsconfig.json", "src/lib/package.json",
                     "src/lib/vite.config.ts", "src/.eslintrc.ts", "Makefile",
                     "scripts/verification/eligibility-review/Cargo.lock",
                     "scripts/verification/environment/Cargo.lock",
                     "scripts/verification/environment/package.json"):
            self.assertEqual(affected([path]), EVERY, path)

    def test_configuration_names_inside_narrowed_folders(self):
        for path in ("src/vite.config.d.ts", "src/vitest.config.mts", "src/lib/svelte.config.ts",
                     "src/lib/app.config.svelte", "src/Vite.Config.ts", "src/tsconfig.app.ts", "src/jsconfig.ts",
                     "src/lib/conf.ts", "src/lib/yarn-lock.ts", "src/lib/a.lock.ts", "src/toolchain.ts",
                     "src-tauri/src/tauri.linux.conf.json", "src-tauri/src/Tauri.conf.json",
                     "src-tauri/src/tauri.conf.rs", "src-tauri/src/x/tauri.macos.conf.json",
                     "src-tauri/src/config.json", "src-tauri/src/BUILD.rs", "src-tauri/src/x/Build.rs",
                     "src-tauri/tests/app.config.rs", "src-tauri/tests/fakes/fake.conf.sh",
                     "docs/config.md", "docs/samples/a.conf.jsonl", "public/app.config.js",
                     "scripts/verification/environment/conf.py", "scripts/verification/environment/a.lock.md",
                     "src/build.ts", "src/lib/package.ts", "src/Cargo.ts", "src/lib/Makefile.ts",
                     "src-tauri/src/Cargo.json", "src-tauri/src/package.rs", "src-tauri/src/build.json",
                     "src-tauri/tests/build.rs", "src-tauri/tests/fakes/build.sh", "docs/build.md",
                     "public/build.js", "scripts/verification/environment/build.py"):
            self.assertEqual(affected([path]), EVERY, path)
            self.assertEqual(classify(path)[1], "tooling, lockfile or configuration", path)
        # Words that only contain those letters stay narrow.
        for path in ("src/lib/configure.ts", "src/lib/conference.ts", "src/lib/locker.ts", "src/lib/unlock.svelte",
                     "src/lib/builder.ts", "src/lib/packages.ts"):
            self.assertEqual(affected([path]), {FRONTEND, TYPES}, path)
        self.assertEqual(affected(["src-tauri/src/settings.rs"]), {RUST})

    def test_hidden_folders_and_tool_output_inside_narrowed_folders(self):
        for path in ("src/.svelte-kit/ambient.d.ts", "src/.svelte-kit/types/a.ts", "src/.vite/deps/a.ts",
                     "src/lib/.cache/a.ts", "src/.hidden.ts", "src-tauri/src/.cargo/a.rs", "src-tauri/src/.a.rs",
                     "docs/.vitepress/a.md", "public/.well-known/a.js", "docs/samples/.a.jsonl",
                     "scripts/verification/environment/.a.py", ".git/HEAD", "src/.git/a.ts"):
            self.assertEqual(affected([path]), EVERY, path)
            self.assertEqual(classify(path)[1], "hidden file or folder", path)
        for path in ("src/build/a.ts", "src/lib/out/a.ts", "src/coverage/a.ts", "src-tauri/src/build/a.rs",
                     "src-tauri/tests/out/a.rs"):
            self.assertEqual(affected([path]), EVERY, path)
            self.assertEqual(classify(path)[1], "generated path", path)

    def test_test_files_outside_src(self):
        for path in ("public/sw.test.js", "public/sw.spec.js", "public/a.Test.js", "docs/a.test.md",
                     "docs/samples/a.spec.jsonl", "src-tauri/src/a.test.rs", "src-tauri/src/a.spec.json",
                     "src-tauri/tests/fakes/a.test.py", "scripts/verification/environment/a.test.py"):
            self.assertEqual(affected([path]), EVERY, path)
            self.assertEqual(classify(path)[1], "test file outside the front-end source", path)
        self.assertEqual(affected(["src/lib/csv.test.ts"]), {FRONTEND, TYPES})
        self.assertEqual(affected(["src/lib/a.spec.ts"]), {FRONTEND, TYPES})
        self.assertEqual(affected(["scripts/verification/environment/test_claims.py"]), {ENVIRONMENT})
        self.assertEqual(affected(["src-tauri/src/verify/tests.rs"]), {RUST})

    def test_generated_paths(self):
        for path in ("dist/index.html", "dist/assets/a.js", "src-tauri/target/debug/council",
                     "src-tauri/gen/schemas/desktop-schema.json", "target/x", "node_modules/svelte/package.json",
                     "src/lib/dist/a.ts", "src/node_modules/a.ts", "src-tauri/src/target/a.rs",
                     "src/gen/a.ts",
                     "src/lib/api.generated.ts", "src/lib/Api.Generated.ts", "src/lib/generated/api.ts",
                     "src/lib/__generated__/api.ts", "src/lib/api_generated.ts", "src/lib/api.gen.ts",
                     "src/lib/gen_api.ts", "src/lib/autogen.ts", "src/lib/a.min.css",
                     "src/lib/__snapshots__/a.test.ts", "src/lib/a.snapshot.ts", "src/lib/a.test.ts.snap",
                     "src-tauri/src/bindings.generated.rs", "src-tauri/src/generated/mod.rs",
                     "src-tauri/src/gen.rs", "src-tauri/tests/generated_cases.rs",
                     "src-tauri/src/optimization/mixed-project.snapshot.json",
                     "src-tauri/src/optimization/new.SNAPSHOT.json",
                     "docs/generated.md", "docs/api.generated.md", "docs/samples/generated.jsonl",
                     "public/app.min.js", "scripts/verification/environment/generated.py",
                     "src-tauri/tests/fakes/fake_generated.py"):
            self.assertEqual(affected([path]), EVERY, path)
            self.assertEqual(classify(path)[1], "generated path", path)
        # The generator is a source, and these names only look close.
        self.assertEqual(affected(["scripts/gen-remote-dispatch.py"]), {RUST})
        for path in ("src/lib/agent.ts", "src/lib/genre.ts", "src/lib/regen.svelte", "src/lib/minimum.ts"):
            self.assertEqual(affected([path]), {FRONTEND, TYPES}, path)

    def test_unknown_paths(self):
        for path in ("LICENSE", "new-folder/a.rs", "scripts/release.sh", "scripts/install.sh",
                     "scripts/bench-chat.mjs", "scripts/orchestration-bench/baseline.json",
                     "scripts/orchestration-bench/bench.py", "scripts/verification/council_pilot/inputs.py",
                     "scripts/verification/environment/sub/a.py", "scripts/verification/environment/a.sh",
                     "scripts/verification/instruction-recovery/check.py",
                     "src", "docs", "src-tauri", "src-tauri/src", "public", "docs/samples",
                     "src/lib/data.json", "src/lib/a.js", "src/a.wasm", "src/Makefile", "src/lib/README.md",
                     "public/a.svelte", "public/a.test.ts", "public/sub/a.png", "index.htm",
                     "src-tauri/a.rs", "src-tauri/tests/a.py", "src-tauri/tests/fakes/a.rb",
                     "src-tauri/tests/fakes/sub/a.py", "src-tauri/tests/a.json", "src-tauri/src/a.toml",
                     "src-tauri/src/a.test.ts", "src-tauri/src/A.svelte", "docs/a.test.ts",
                     "docs/samples/a.json", "docs/samples/sub/a.jsonl", "scripts/gen-remote-dispatch.sh"):
            self.assertEqual(affected([path]), EVERY, path)

    def test_ambiguous_spellings(self):
        for path in ("SRC/main.ts", "Src/main.ts", "src/Main.TS", "src/a.Svelte", "Docs/a.md", "docs/a.MD",
                     "readme.md", "README.MD", "Src-Tauri/src/a.rs", "src-tauri2/src/a.rs", "src-tauri/SRC/a.rs",
                     "src_tauri/src/a.rs", "srcs/a.ts", "docs2/a.md", "INDEX.html", "src/a.ts~", "src/a.ts.bak",
                     "src/a.ts.orig", "src/a", "src/.a.ts", "docs/.md", "src/a.rs.ts/b"):
            self.assertEqual(affected([path]), EVERY, path)

    def test_malformed_paths(self):
        for path in ("", " ", "/src/main.ts", "./src/main.ts", "src/./main.ts", "src/../src/main.ts",
                     "../src/main.ts", "src//main.ts", "src/main.ts/", "src/", "src\\main.ts",
                     "C:/src/main.ts", "src/main.ts ", " src/main.ts", "src/my file.ts", "src/main.ts\n",
                     "src/main.ts\x00", "src/\tmain.ts", "src/*.ts", "src/{a,b}.ts", "src/ma\u0456n.ts",
                     "src/caf\u00e9.ts", "src/a.ts.", "src/a./b.ts", "-src/a.ts", "src/main.ts\nREADME.md",
                     "a" * 241, "src/" + "a" * 240 + ".ts", "docs/a.md:docs/b.md", "'src/main.ts'",
                     "\"src/main.ts\"", "src/main.ts -> src/other.ts", "R100\tsrc/a.ts\tsrc/b.ts"):
            self.assertEqual(affected([path]), EVERY, repr(path))

    def test_bad_input_shapes_never_raise(self):
        for paths in ([], (), ("src/main.ts",), ("src/main.ts", "src/App.svelte"), None, "src/main.ts", b"src/main.ts", 7, {"src/main.ts"}, {"src/main.ts": 1},
                      iter(["src/main.ts"]), [None], [7], [b"src/main.ts"], [["src/main.ts"]],
                      ["src/main.ts", None], ["src/main.ts"] * (inputs.MAX_PATHS + 1)):
            self.assertEqual(affected(paths), EVERY, repr(paths)[:60])
        self.assertEqual(affected(["src/main.ts"] * inputs.MAX_PATHS), {FRONTEND, TYPES})

    def test_classify_reports_a_reason(self):
        self.assertEqual(classify("src/main.ts"), (frozenset({FRONTEND, TYPES}), "front-end source"))
        self.assertEqual(classify("package.json")[1], "tooling, lockfile or configuration")
        self.assertEqual(classify(".gitignore")[1], "hidden file or folder")
        self.assertEqual(classify("dist/a.js")[1], "generated path")
        self.assertEqual(classify("LICENSE")[1], "unknown path")
        self.assertEqual(classify("/x")[1], "malformed path")
        self.assertEqual(classify(None)[1], "not a string")


@unittest.skipUnless((ROOT / "src-tauri" / "src").is_dir() and (ROOT / "src").is_dir(), "not in a Council checkout")
class Checkout(unittest.TestCase):
    """Read-only scan of this checkout: the table still matches what the code reads."""

    @classmethod
    def setUpClass(cls):
        cls.files = tracked_like()

    def under(self, prefix):
        return [p for p in self.files if p == prefix or p.startswith(prefix.rstrip("/") + "/")]

    def test_every_file_classifies(self):
        self.assertGreater(len(self.files), 300)
        for path in self.files:
            recipes, reason = classify(path)
            self.assertNotEqual(reason, "malformed path", path)
            self.assertLessEqual(recipes, ALL, path)
            self.assertEqual(affected([path]), set(recipes), path)

    def test_ignored_folders_are_all(self):
        for line in (ROOT / ".gitignore").read_text().split():
            self.assertEqual(affected([line.rstrip("/") + "/x"]), EVERY, line)

    def test_rust_reads_outside_its_folder_are_covered(self):
        literal = re.compile(r'"((?:[^"\\]|\\.)*)"')
        include = re.compile(r'include(?:_str|_bytes)?!\(\s*"((?:[^"\\]|\\.)*)"')
        found = 0
        for path in self.under("src-tauri"):
            if not path.endswith(".rs"):
                continue
            text = (ROOT / path).read_text(errors="replace")
            refs = [(m.group(1), Path(path).parent) for m in include.finditer(text)]
            lines = text.split("\n")
            for i, line in enumerate(lines):
                if "CARGO_MANIFEST_DIR" in line:
                    for near in lines[max(0, i - 3): i + 4]:
                        refs += [(m.group(1).split("{}", 1)[-1].lstrip("/"), Path("src-tauri"))
                                 for m in literal.finditer(near) if "../" in m.group(1)]
            for ref, base in refs:
                target = os.path.normpath((base / ref.split("{", 1)[0]).as_posix())
                if target.startswith("..") or target.startswith("src-tauri/src/"):
                    continue
                found += 1
                hits = [target] if "{" not in ref else self.under(target)
                self.assertTrue(hits, f"{path}: {ref}")
                for hit in hits:
                    self.assertIn(RUST, affected([hit]), f"{path} reads {hit}")
        self.assertGreaterEqual(found, 10)

    def test_front_end_reads_outside_its_folder_are_covered(self):
        relative = re.compile(r'["\']((?:\.\./)+[^"\'\n]*)["\']')
        found = 0
        for path in self.under("src"):
            text = (ROOT / path).read_text(errors="replace")
            for m in relative.finditer(text):
                target = os.path.normpath((Path(path).parent / m.group(1)).as_posix())
                if target.startswith("src/"):
                    continue
                found += 1
                self.assertLessEqual({FRONTEND, TYPES}, affected([target]), f"{path} reads {target}")
        self.assertGreaterEqual(found, 3)

    def test_front_end_has_no_other_file_readers(self):
        # A raw, URL or filesystem read would be an input this table can't see.
        pattern = re.compile(r"readFileSync|node:fs|from [\"']fs[\"']|\?raw[\"']|\?url[\"']|\?worker[\"']")
        for path in self.under("src"):
            self.assertIsNone(pattern.search((ROOT / path).read_text(errors="replace")), path)

    def test_narrowed_scripts_stay_put(self):
        # The dispatch generator reads only Rust's folder.
        text = (ROOT / "scripts/gen-remote-dispatch.py").read_text()
        self.assertIn('"..", "src-tauri", "src"', text)
        self.assertEqual(re.findall(r'os\.path\.join\(ROOT, ([^)]*)\)', text),
                         ['"commands.rs"', '"remote", "dispatch.rs"'])
        # The environment tool is one flat folder of Python and notes.
        for path in self.under("scripts/verification/environment"):
            self.assertEqual(affected([path]), {ENVIRONMENT}, path)
        # vitest and svelte-check collect from the whole checkout: none of their file kinds
        # may sit in a narrowed place outside src.
        for path in self.files:
            if re.search(r"\.(test|spec)\.[cm]?[jt]sx?$|\.svelte$", path) and not path.startswith("src/"):
                self.assertEqual(affected([path]), EVERY, path)
        # The same invariant over names that are not in the checkout: wherever a rule narrows
        # outside src, a vitest or svelte-check file kind in that place must not be narrowed.
        places = ("", "public/", "docs/", "docs/samples/", "src-tauri/", "src-tauri/src/", "src-tauri/src/x/",
                  "src-tauri/tests/", "src-tauri/tests/fakes/", "scripts/", "scripts/verification/environment/")
        names = [f"a.{kind}.{ext}" for kind in ("test", "spec")
                 for ext in ("js", "ts", "mjs", "cjs", "mts", "cts", "jsx", "tsx")] + ["A.svelte", "a.svelte"]
        for place in places:
            for name in names:
                self.assertEqual(affected([place + name]), EVERY, place + name)


if __name__ == "__main__":
    unittest.main()
