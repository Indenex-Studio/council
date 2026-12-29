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
python3 scripts/proof.py --retry   # an author after a fix: see "After a fix"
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
| Orchestration without the desktop | The offline harness and its queue contract |
| Artifact sandbox in the real app | The app window blocks every escape attempt, and the probe does catch a sandbox weakened on purpose |
| Real app opens, closes and reopens | The window draws on both starts, and Everything (`auto_approve = "all"`) is still set after. Pictures: `src-tauri/target/proof/window-1.png` and `window-2.png` |

Each run first installs exactly the npm packages the commit locks. A leftover `.only` in a front-end test fails.

A failed check, a check that ran no tests or only some of them, a missing tool or a timeout all mean
**not proven**. When the build fails, the Rust check and the window checks fail without running, in every kind of
proof, because they would run on the front end and app of an earlier commit. There are no automatic retries. The report says when it isn't the first run of that commit
in the container, and how the earlier ones went. If a test fails and then passes, name the test in the
pull request.

## When the connection drops

The checks run in a process of their own, so they go on when the command or the chat that started them is
cut off. In the same container, `--result` waits for that run and prints its report, now or later. Running
the proof again while it is still going follows the same run instead of starting a second. Once a minute it
prints what is still being worked on, so a long compile doesn't look like a dead worker.

The result is lost with the container. A reviewer whose container is gone has to prove the commit again.

## After a fix

`python3 scripts/proof.py` always runs every check. An author who has fixed something can ask for less:

```bash
python3 scripts/proof.py --retry
```

It runs what failed, what belongs with it, and everything the fix can reach. It leaves a check out only when all of this holds:

- **The check last ran here, and passed.** Here means this worker, in this container, on this checkout. The
  record is kept under the home folder, outside the checkout, and names all three. A copied checkout, a restored
  container or another worker brings no passes along. Only Claude cloud names its worker and container: in Codex
  cloud and in the Docker image `--retry` runs every check. Only a check's last run counts. An older pass is void
  once the check has failed, or was started again in a run that never finished.
- **That run ended whole:** with its report in place, on the commit, the files and the tools it began with. The run
  is written down as finished only after its report, so one that was cut off at any point before that supplies nothing.
- **Every run since is written down.** Each run is listed in `src-tauri/target/` and in the record, and names the run
  before it. From a pass on, both must tell of the same runs in the same order, and of each run which checks it ran and
  how they ended, just as its own saved report does. The commit, its tree and the runs that passes were taken from have
  to be the same in all of these, too. Each run tells of every check once, as run or as reused. What it
  reused must be the newest result that check had by then, with no change in between that the check can read. Whatever is
  missing, told twice, out of place, different or unreadable may have been a failure, so nothing from before it counts.
  That includes a run that was cut off.
- **No file the check can read has changed since the commit it passed on.** Every path that differs between
  that commit and this one counts, with both ends of a move and what was deleted. That commit must still be
  in the checkout, and this one must be built on it. The comparison always starts from the commit the check really
  ran on, never from one where it was only left out.
- **Nothing else in the checkout has changed either,** whatever git was told to ignore. Every file is compared by
  its contents, so a file hidden by `.gitignore`, `.git/info/exclude`, `assume-unchanged` or `skip-worktree` counts. `dist`,
  `src-tauri/gen` and `src-tauri/target` must be as the last run left them, so after a build or `cargo test` by hand a retry
  runs everything. So does a change that something else makes there between two checks of a run. While cargo itself is at
  work, its files can't be told from others. The root's `node_modules` is installed anew first. It must then hold what
  the check passed with, and stay like that to the end of the run. While there is a link in the checkout, in the
  commit or not, nothing is left out, because what it points to
  can change unseen.
- **The tools and settings are the same:** this script, every installed system package, the files under `/usr` and `/etc`,
  the folders of Rust, Node and Python with everybody's and the user's own packages, the unpacked crates, every program
  on the path, git's settings, the settings files above the checkout, and every environment variable with the files and
  folders it names, also in a list and with spaces. Links in those folders are followed, and a link into a `node_modules`
  folder counts for all of that folder. One to a folder that is always in use, such as the home folder, makes the retry
  run everything. A tool replaced by another of the same version, size
  and date shows, and so does a change of who may run, read or write a file or folder. While a folder among these can't
  be listed, nothing is left out. Settings for cargo (`.cargo/config.toml`) can put any program in place of another,
  so while there are any, in the checkout, above it or in cargo's home, nothing is left out. Four variables that differ from shell to shell don't count (`HARMLESS` in the
  script). Values are only kept as part of one hash. A session that was started again has other variables, so its first
  retry runs everything.
- **What the tools and settings lead to is the same, too.** The retry follows each program on the path or named by a
  variable, and npm's settings under any name, to the files and folders they speak of, and so on from there. A program or
  library outside the system's folders, also one behind a link, counts with all of the folder it was installed in (the one
  above `bin` or `lib`, or the one with its `package.json`) and with the libraries it is linked with. Nothing is run to
  find any of this out, so whatever isn't written down word for word makes every check run:
  - **A script** for `sh`, `dash` or `bash` may hold only comments and commands that name a program by its whole path,
    with fixed words behind it and `"$@"`, each on a line of its own. The retry doesn't try to read more shell than that.
    A variable, `cd`, a script that is loaded, an escape, a pipe, an option for the shell, or a command that is handed to
    another program such as `flock`, `env` or `sh`: each can lead to a program that nobody compared. So can a script in
    another language. Scripts that came with the container's image, with a system package or from Claude itself are let
    off. They are told by the time of their last change, which can't be set, or by the package's own checksum.
  - **A settings file that a variable names** may hold only whole paths and plain values. A path from its own folder
    (`parts/driver`), a file name (`driver.txt`), the name of a file beside it, a variable, or a word such as `include`
    can bring in a file that nobody compared. The same goes for npm's settings.
  - **What a shell takes up before a script** (`BASH_ENV`, `ENV` and functions handed on to it), and a variable with `$`,
    a backtick or a backslash in its value.
  - **Options for Node** may only be the few that are known to load no file, in `NODE_OPTIONS`, under any spelling of npm's
    `node-options` and in a script. So `--require`, `--import` and `--loader` always run everything.
  - **A file or folder that can't be compared,** because it is always in use, too long or can't be read.

  What the retry can't see is a path inside a compiled program, or one that a file of the checkout itself puts together, such
  as `vite.config.ts`. In the CLIs' own folders only programs are opened.
- **All of that still holds at the end.** When anything a reused check relies on changed while the others ran, the
  retry fails and says so.
- **Its report, log and pictures from that run are all still there, unchanged.** They are copied to
  `src-tauri/target/proof/reused/`, with a folder for each run they come from.

When any of this is not certain, the check runs. Only two kinds of change are known to stay out of reach of
some checks:

| A change only to | Does not reach |
|---|---|
| Rust files (`.rs`) under `src-tauri/src/` and `src-tauri/tests/` | Front-end types |
| `.ts`, `.svelte` and `.css` files under `src/` | Orchestration without the desktop |

Some front-end tests read Rust files, to compare both sides, so they run after a Rust fix.

A change to anything else reaches every check. That is decided before the table is looked at, wherever the
file lies, for manifests, lock files, build scripts (`build.rs`), settings for tools (a name with `config`, `setup`
or `workspace` in it, any `.toml`), hidden files and folders, and folders named `node_modules`, `target`, `dist` or
`gen`. It also holds for every other kind of file in those two folders, such as a test's stand-in script or a
recorded result, and for `scripts/`, `docs/`, the workflows and a file in a new place. A link or another
repository among the changes reaches every check too, because it can stand for any path. The Rust tests read
across the checkout (recorded samples in `docs/`, scripts, `node_modules`) and the app holds the front end, so no
change is kept from them.

The Rust check and the two window checks use the app and front end that the build makes. These four run together or not
at all: when one of them has to run, so do the other three. That makes a retry after a failed Rust or window check
nearly as long as a whole proof.

What that saves, measured in one Claude cloud container in December 2026 with everything already compiled:

| Run | Time | Taken from earlier passes |
|---|---|---|
| Whole proof | 9½ to 13½ min | nothing |
| `--retry` after a change in `src/` | about 9 min | Orchestration without the desktop |
| `--retry` after a change in `src-tauri/src/` | as long as the whole | Front-end types |
| `--retry` on a commit that passed | 30 s | all 8 |

So a retry saves about a minute after a front-end fix, and nothing after a Rust fix. In a new container there is nothing to
take, and it takes as long as the whole proof.

Three things always run every check:

- **A review.** A reviewer never passes `--retry`, and never counts a check that the author's report lists as not
  run again. The author's passes are not in the reviewer's container either.
- **A commit that changes Council's version, and `main` itself,** also when that very commit passed a moment ago. A
  merged release is `main`, whatever its merge commit is called.
- **`--landed`,** which refuses a proof that left checks out.

The report says in its first line how many checks were taken from earlier passes. It lists them apart from the
checks that ran, each with the full commit it passed on, and then says why every other check ran again. Put
that report in the pull request as it is.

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
