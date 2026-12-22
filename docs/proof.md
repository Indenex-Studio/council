# Proving a change

GitHub Actions only builds Council. It runs no tests, so a green check there says the app compiled and
nothing more. A change is proven by cloud workers, in three parts:

1. **Verification.** The author's worker commits, merges the latest `main` into its branch and runs
   `python3 scripts/proof.py` in its cloud container.
2. **Proof of work.** The script writes `src-tauri/target/proof/proof.md`: the commit, its git tree, and
   for each check whether it passed, how many tests ran or were skipped, and how long it took. The author puts that report
   in the pull request.
3. **Independent review.** Another cloud worker reads the diff and runs the proof again on the same commit
   in its own container. Its report must name the same tree and pass. The author's report alone is a claim.

Merge when the reviewer finds no blockers and the reviewer's own proof passes. After merging, the
reviewer or whoever merged runs `python3 scripts/proof.py --landed`, which checks that `main` is exactly
the tree that was proven. It differs when something else merged in between; then run the proof on `main`.

## Running it

```bash
python3 scripts/proof.py --setup   # once per container
python3 scripts/proof.py
```

It never runs on the user's computers and refuses to start outside a cloud container. Claude cloud
containers are recognised; in a Codex cloud container set `COUNCIL_PROOF_CLOUD=1`.

It also refuses uncommitted changes, and a branch that doesn't contain the latest `main`, because then
the tree it tests isn't the tree that would land. A Codex cloud checkout has no `origin` to compare with, so
pass `--base <commit>`, the `origin/main` commit named in the author's report. Whoever merges still runs
`--landed` in a container with `origin`.

| Check | What it shows |
|---|---|
| Front-end tests, front-end types | `vitest` and `svelte-check` |
| Script tests | The proof script, orchestration bench and verification environment tests |
| Whole app build | The front end and the app build together |
| Rust, coordinator and worker, and device tests | Unit tests, then a coordinator running workers through the real `council mcp` helper, and a worker on another computer. The CLIs are stand-ins |
| Orchestration without the desktop | The offline harness and its queue contract |
| Artifact sandbox in the real app | The app window blocks every escape attempt, and the probe does catch a sandbox weakened on purpose |
| Real app opens, closes and reopens | The window draws on both starts, and Everything (`auto_approve = "all"`) is still set after. Pictures: `src-tauri/target/proof/window-1.png` and `window-2.png` |

Each run first installs exactly the npm packages the commit locks. A leftover `.only` in a front-end test fails.

A failed check, a check that ran no tests, a missing tool or a timeout all mean **not proven**. There are
no automatic retries: if a test fails and then passes on a second run, say so in the pull request and
name the test.

## What it does not show

- Real Claude and Codex accounts. Those tests cost real prompts and stay manual (README, "Run tests").
- The release build itself, which is made by GitHub with different optimization and signed there.
- That the sandbox blocks the open internet, when the container has none itself. The control run catches
  loosened storage and app access, not that.
- How a graphical change looks. That still needs the user's sign-off.

## Releases

The version bump is a pull request like any other and is proven the same way:

1. On a branch, `scripts/release.sh --bump 0.2.0` commits the new version. Open a pull request, prove it,
   have it reviewed and merge it.
2. On that merged `main`, `scripts/release.sh 0.2.0` tags it. It refuses when the checkout isn't exactly
   `origin/main` at that version.

It can't see the proof itself, and nothing on GitHub stops a tag whose tests fail.
