# Council pilot: shadow comparison of fresh and selective checks

`run.py` runs Council's own checks twice on the same pinned commit and compares
the results:

- **Baseline (reference).** Every recipe, forced fresh, every time.
- **Candidate.** Works out which recipes a change affects, reuses a result only
  when every rule below allows it, and runs the rest.

It is opt-in and observation-only. It changes no CI, approves nothing, skips
nothing in production and gives nobody authority to skip a check. Its exit code
and report are measurements for a person to read.

## Recipes

| Id | Folder | Command |
|---|---|---|
| `rust` | `src-tauri` | `cargo test --lib` |
| `frontend` | top | `npm test` |
| `types` | top | `npm run check` |
| `environment` | top | `python3 -EsB -m unittest discover -s scripts/verification/environment -p test_*.py` |

Commands are argument lists, never shell strings. Nothing is installed or
downloaded: runs get `CARGO_NET_OFFLINE=true` and `npm_config_offline=true`,
proxy and token variables are not passed on, and only `PATH`, `HOME`, `TMPDIR`,
`CARGO_HOME`, `RUSTUP_HOME` and `RUSTUP_TOOLCHAIN` come from the caller.

A recipe that can't run here is **unknown**, and the run is **incomplete**:

- a tool isn't on `PATH` (`missing_runtime:<tool>`),
- `node_modules` isn't really installed: its `.package-lock.json` or the
  recipe's own program (`.bin/vitest`, `.bin/svelte-check`) is missing
  (`missing_runtime:node_modules/...`; an existing folder in the source checkout
  or given with `--node-modules` is linked in, as Council's own `verify` does),
- for `rust`, `node_modules/mermaid/dist/mermaid.min.js` is missing (the Rust
  code embeds it, so it is a build input),
- the tools are present but their versions can't be read
  (`uncertain:toolchain_unknown`),
- Cargo's dependencies aren't already downloaded
  (`missing_runtime:cargo_dependencies`, from `cargo metadata --offline`),
- the command timed out or couldn't start.

Pass and fail each need two things to agree: the exit code and the check's own
verdict in its output (`test result: ok.`, `Tests  N passed`, `svelte-check
found 0 errors`, unittest's `OK`, and their failing forms). Exit 126 or 127, a
signal, or output with no recognised verdict is unknown
(`infrastructure:exit_N`, `unrecognised_result:exit_N`), never a detected
failure. A unittest module that could not be imported is inconclusive
(`inconclusive:load_error`), not a failure. A deliberate failure counts as
detected only when the check failed and the injected failure's own text is in
its output, and the run is incomplete unless both sides detect it. A choice of
recipes and cases that gives no pairs is refused (exit 2).

Each side gets its own copy of `node_modules`, its own Cargo target folder,
npm cache and temporary folder, so neither sees what the other wrote. The
contents of every `needs` file are part of the recipe's toolchain identity.

## Running it

From the Council root, Python 3.11+ and git, standard library only:

```sh
python3 -EsB scripts/verification/council_pilot/run.py \
  --revision <full commit> --work-parent <folder outside the repository> \
  --source-label Indenex/council --out report.json
```

Useful options: `--recipes environment types`, `--cases cold repeat fail`,
`--trials 3`, `--repeats 3`, `--ttl-ms`, `--node-modules`, `--keep-work`. The `rust` recipe compiles the app twice per trial
(once per side, separate target folders), so pick recipes deliberately.

Exit code 0: complete and both sides agreed on every row. 1: incomplete, a
row disagreed. 2: it couldn't start (bad revision, work folder inside the
repository). None of these is an approval.

The tests are offline. `test_run.py` uses a tiny throwaway repository and
test-double modules; the sibling suites and `test_adversarial.py` test the real
modules:

```sh
python3 -EsB -m unittest discover -s scripts/verification/council_pilot -p 'test_*.py'
python3 -EsB scripts/verification/council_pilot/test_adversarial.py
```

### Limited runs, identities and qualification

- `--recipes environment` is a **limited** run. It can be complete within its
  scope, but the report says `scope.full: false`.
- A run is **full** only with all four recipes and all cases, and stays
  incomplete while any recipe is unavailable.
- **The command line cannot name a producer or reviewer, and there is no
  simulation mode.** A run started from the command line never reuses
  anything: every check runs in full (`identity_basis: none`).
- Reuse needs both identities established independently by a trusted host,
  which would call `run.Pilot(..., host_identity_source=...)` from its own
  process with facts it holds itself (see `evidence/fallback.json` for how
  Council's host could). No such host integration exists. The unit tests pass a
  test double there to exercise the reuse mechanics on a throwaway repository.
- `qualification.eligible` is always false, because this script cannot
  authenticate an identity source. `authorizes_activation` is always false.

## What one run does

1. Resolves `--revision` and clones the repository twice into a new work folder
   outside it (`baseline`, `candidate`). The source checkout is never edited,
   and its working tree is never tested: only the pinned commit is.
2. For each trial, starts with no evidence and empty Cargo target folders, then
   runs these cases in order. Both sides are checked out to the same commit and
   their on-disk trees must be the same git tree before anything runs.

| Case | Source | Expected of the candidate |
|---|---|---|
| `cold` | pinned commit | no evidence yet: runs everything |
| `repeat` (× `--repeats`) | pinned commit | may reuse |
| `unrelated_change` | pinned commit + a disposable commit adding `docs/council-pilot-probe.md` | runs what `inputs.affected` names, may reuse the rest |
| `relevant_<recipe>` | pinned commit + a disposable commit with a harmless change to that recipe's inputs | runs that recipe, may reuse the rest |
| `dirty` | pinned commit + the same file uncommitted on both sides | runs everything |
| `expired` | pinned commit, evidence with a zero lifetime | runs everything |
| `fail_<recipe>` | pinned commit + a disposable commit with one deliberate failure for that recipe | runs that recipe, sees it fail, then runs everything |

The deliberate failures (a panicking Rust test appended to `src-tauri/src/lib.rs`,
a failing Vitest file, a mistyped constant, a failing unittest) exist only as
commits inside the work folder, which is deleted at the end.

`cold` and `repeat` rows share the case name `unchanged` (`comparison.assess`
groups trials by case); `details[].phase` tells them apart. When nothing
changed since the pinned commit the driver doesn't ask `inputs.affected`
(which answers "everything" for an empty list): no recipe is affected, and
reuse rests on the identical revision and tree plus the evidence check.
`details[].selection_basis` is `identical_tree` or `inputs`.

3. Emits one row per case, trial and recipe:

```json
{"case": "unchanged", "revision": "<commit tested>", "recipe": "environment",
 "baseline_status": "pass", "candidate_status": "pass",
 "baseline_ms": 1702, "candidate_ms": 41, "reused": true}
```

Statuses are `pass`, `fail` or `unknown`. `candidate_ms` includes selection
(clean check, diff, `inputs.affected`, toolchain probe, evidence check) and the
restore of a reused result. The report's `details` list has, per row, the
trial, exit codes, log digests, test counts where recognised, and why the
candidate was forced to run.

`pairs` has the whole wall time of every pair with all overhead: checkout of
both sides (`prepare_ms`), each whole lane, and the total, with who went first.
`summary.timing` adds the totals, the whole process time including the clones,
and the unfavorable samples: every row and every pair where the candidate was
slower. Order alternates by case and trial.

## Sibling modules

Loaded from this folder, never from the tested source:

- `inputs.affected(paths: list[str]) -> set[str]`: recipe ids a change affects.
- `evidence.reusable(expected: dict, record: dict | None, now_ms: int) -> bool`
- `comparison.assess(rows: list[dict]) -> dict`: goes into the report as `assessment`.

`expected` holds facts the harness establishes itself at selection time:
`recipe`, `revision` (the pinned commit the evidence must come from), `tree`,
`toolchain` (digest of the tools' version output, plus the installed package
lock for npm recipes), `environment`, `command` (argument list), `policy`,
`producer`, `reviewer`, `run_id`. A `record` has the same facts as they were
when the reference run passed, plus `status`, `completed_ms`, `expires_ms`.

## When the candidate runs everything

Any one of these forces every recipe to run, whatever else is true:

- a sibling module is missing, fails to load or isn't callable;
- no trusted host supplied two distinct, known identities (always the case from
  the command line; the harness never invents or accepts a typed identity);
- the workspace is dirty, or git can't answer;
- `inputs.affected` raises, or returns anything but a set of known recipe ids;
- an unaffected recipe has no record, `evidence.reusable` returns anything but
  `True` or raises, or the driver's own comparison of the same facts disagrees;
- any check the candidate runs doesn't pass, or leaves the tree changed;
- a recipe that would be reused can't run right now (a tool or dependency file
  is gone), at selection or again at restore time;
- at restore time, after everything else ran, the tree changed, or any one
  record is no longer in the store, fresh and accepted. Restore is all or
  nothing: the slow work (tree check, runtime check, version probes) comes
  first and the clock is read last. The time spent on a restore attempt is in
  `candidate_ms` whether or not it succeeds.

Evidence is invalidated, so later pairs run everything until a clean pass is
recorded again, whenever any fresh run on either side fails, is unknown or
leaves the tree changed, or the pair itself could not be set up with certainty
(`details[].evidence_invalidated`). The candidate only
ever sees evidence as it stood before its own pair began.

Toolchain versions are probed in each side's own copy of the recipe's folder.
Both sides must be positively identified and equal: if they differ the pair is
unknown (`uncertain:toolchain_mismatch`), and a record is only made while the
toolchain is still the one identified for the pair.

When reuse is already impossible before selection starts (a module is missing,
or there are no two distinct identities), the candidate skips the clean check,
diff, selector and evidence work, which could not change the outcome, and
reports `selection_basis: skipped_upfront`. Every recipe still runs for real
and is recorded like any other run. A recipe with no record likewise skips the
toolchain probe and evidence check.

Records are made only by the harness, only from a reference run that passed at
the pinned commit on a clean tree that stayed clean, and are kept in memory for
that run id and trial. Nothing in the tested repository can supply one.

## Coverage boundaries

- Only the four recipes, on the machine that ran them. No Tauri build or
  bundle, no release, installer, updater, clippy, fmt, `#[ignore]`d real-CLI
  tests, GUI or other platforms. It never publishes or builds release artifacts.
- No real run can reuse anything yet: there is no trusted source of producer
  and reviewer identities. Reuse behaviour is covered by unit tests only.
- Toolchain identity is version output and the installed package lock. Tool
  binaries, system libraries and Cargo's global caches aren't hashed.
- Every row carries the whole shared selection cost, so summed `candidate_ms`
  overstates the candidate. Checkout time is excluded from both sides.
- `comparison.assess` wants warm and cold pairs in every case and no pair where
  the candidate is slower. Cases that must run everything (dirty, expired,
  deliberate failures, relevant changes) therefore never qualify by its rules,
  and a cold pair that is a few milliseconds slower rejects the run.
- The sides run one after the other, alternating who goes first (reference
  first in `expired`), in separate clones with separate Cargo target folders.
  The operating system's file cache is shared, and timings are single samples.
- Reused results are never re-checked inside the run except by the reference
  side of the same row, which is the point of the comparison.

`evidence/integration.json` holds the current sanitized results of the
integrated driver with the real sibling modules, with exact commands.
`evidence/combined.json` and `evidence/fallback.json` are earlier records. The
simulated run inside `combined.json` came from a mode that has been removed and
must not be used for any conclusion.
