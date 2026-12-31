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
python3 scripts/proof.py --check   # seconds: can this container run it?
python3 scripts/proof.py
python3 scripts/proof.py --result  # after a lost connection
```

| Exit code | Meaning |
|---|---|
| 0 | Proven |
| 1 | A check failed |
| 2 | Not known. This container can't run the proof, or the run was cut off. Not a finding against the commit, and not a pass |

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
| Orchestration without the desktop | The queue contract, the library built without Tauri, and the tests that only that build has. See "One library, two builds" |
| A large, busy project | Council keeps moving with 1,159 old workers, a queue full of finished work, launches at the same moment and a merge during one. See "A large, busy project" |
| Artifact sandbox in the real app | The app window blocks every escape attempt, and the probe does catch a sandbox weakened on purpose |
| Real app opens, closes and reopens | The window draws on both starts, and Everything (`auto_approve = "all"`) is still set after. Pictures: `src-tauri/target/proof/window-1.png` and `window-2.png` |

Each run first installs exactly the npm packages the commit locks. A leftover `.only` in a front-end test fails.

A failed check, a check that ran no tests or only some of them, a missing tool or a timeout all mean
**not proven**. There are no automatic retries. The report says when it isn't the first run of that commit
in the container, and how the earlier ones went. If a test fails and then passes, name the test in the
pull request.

## One library, two builds

`scripts/orchestration-offline.py` builds the app's library a second time, with stand-ins for Tauri. Nearly all of
its tests are the same functions in the same files as in the app's own library. Each of them runs once, in the Rust
check, against the build that ships. The headless check still compiles everything, and runs what the Rust check
didn't pass by the same name in this very run: today the nine `orchestration_commands::` tests. If the app's library
tests fail, or never ran, every headless test runs.

Each Rust test program is asked for its list of tests, and its counts must be that list less the ignored and the
left out ones. The headless-only tests are also counted in the source, so one that is written there but not compiled
or not run fails the check.

What this gives up: a shared test that fails only against the stand-ins or against the features that crates have
without Tauri (18 of them differ), neither of which ships, and a second try at catching a test that fails now and
then. To run them all by hand after a proof, in `src-tauri`: `cargo test --manifest-path target/core/Cargo.toml --lib`.

## A large, busy project

Most tests use a small, new project. Several speed-ups passed them and then met a limit that only a large project
reaches. `src-tauri/tests/busy.rs` makes a project of the size of a real one, from made-up data only, and works in it as
the app does. It takes less than a minute and runs in every proof, so also in the one of each release.

| Step | What it would have caught |
|---|---|
| The coordinator asks for its workers and gets the list within 5 seconds | The list took 70 to 900 seconds with 1,159 workers |
| It rests after an answer that comes when its turn has ended, and hears the next note | It stayed on "working" for 14.5 hours |
| Four cloud workers started at once all launch, with 300 entries of finished work in the queue | Nothing that had to queue started once 256 entries were open |
| Something is merged while the first of them downloads the repository | That launch failed for good |
| One full heartbeat ends within 15 seconds | It took 16 to 24 seconds in 0.7.0, and comes every 30 |

The report shows how long each step took. A time that creeps up towards its limit is a warning before it fails.
Every step runs even when an earlier one failed, so one run names everything that is wrong.

On Council 0.7.0 it fails on all four of these setbacks at once. To see that again, copy `busy.rs` and the two stand-ins it
uses (`fake_busy_coordinator.py`, `fake_claude_cloud.py`) into a checkout of `v0.7.0`.

**When you add something whose cost or limit depends on how much there is, make the project in `busy.rs` hold that much
of it.** When a real project outgrows the numbers in `BUSY`, raise them.

It shows nothing about real GitHub, Claude or Codex, which are stand-ins here, or about how a merge robot of the project's
own treats a pull request. Its times are of a debug build. To run it alone, in `src-tauri`:
`cargo test --locked --test busy -- --nocapture`.

## When the connection drops

The checks run in a process of their own, so they go on when the command or the chat that started them is
cut off. In the same container, `--result` waits for that run and prints its report, now or later. Running
the proof again while it is still going follows the same run instead of starting a second. Once a minute it
prints what is still being worked on, so a long compile doesn't look like a dead worker.

The result is lost with the container. A reviewer whose container is gone has to prove the commit again.

## Containers that can't run it

`--check` names everything that is missing: tools, development libraries, a working Rust toolchain, the
virtual display, disk space and the locked crates. `--setup` installs all of it, Rust included, except
Node, and needs root or `sudo` and the internet.

Codex cloud gives neither root nor `sudo`, but it does have Docker. There the same commands use a Docker image
with the system packages and Node in it: `--setup` builds it, and `--check` and the proof run in it on the
same checkout. The report then says "in Council's Docker image". `--result` and `--landed` work as they do
elsewhere. When the image isn't there, or `proof.py` asks for other packages than it holds, `--check` says so
and the proof builds it first. That takes a few minutes and needs Docker Hub and Ubuntu's package servers. It
connects directly, and through the machine's proxy only when that fails. If neither works, the command names
what failed and exits with 2, which says nothing about the commit. Rust and the downloaded crates are kept in
`.council-proof` beside the checkout, because Codex's home folder is read-only.

A manifest or lock file that is wrong in the commit itself is a failed check, not a missing piece.

A reviewer in Codex cloud needs an environment that is prepared once (chatgpt.com, **Settings → Codex Cloud →
Environments**), as [OpenAI describes](https://learn.chatgpt.com/docs/environments/cloud-environments):

1. **Repositories:** this one. With an environment ID, Codex checks out only what the environment lists.
2. **Install script:** `COUNCIL_PROOF_CLOUD=1 python3 scripts/proof.py --setup`. Leave **Start skill** empty.
3. **Environment variable:** `COUNCIL_PROOF_CLOUD` = `1`
4. **Public internet access:** at least **Enable package manager domains**. A published environment is a copy of
   the files as they were. Codex refreshes the repository but doesn't run the install script again, so
   packages added since are downloaded when the proof runs. Not yet seen in Codex: whether a new task still
   has the Docker image, and whether this access level reaches Docker Hub to build it again. If a reviewer
   reports that the image can't be built, allow `docker.io`, `docker.com` and `ubuntu.com` as well.
5. In the setup chat, run the install script and then `python3 scripts/proof.py --check`. Publish once that passes.
6. Put the environment's ID (`asenvcfg_…`) in the project's settings in Council, under **Codex cloud
   environment**. Left empty, Codex runs in OpenAI's default environment, without this setup, even when an
   environment for the repo exists.

Edit and republish it when `--check` starts to name something missing, such as a new system library.

A reviewer that still can't run the proof ends with `COUNCIL_VERDICT: BLOCKED <sha>`. Council then sends no
correction to the worker, starts no second reviewer, and tells the user once what is missing.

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
