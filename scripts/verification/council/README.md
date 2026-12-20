# Council shadow planner

**Observation only.** Existing CI, review, update and release requirements
remain authoritative. A plan confers no permission and supplies no results,
trust, decisions or approvals. Only the Council adapter lives here.

For one exact integration candidate, use the [T219 host bridge](SHADOW.md).
Its offline command reconstructs the pinned T208 input in RAM or inspects
an existing local Git object. It separates the v1 plan, external gates,
missing evidence and synthetic harness observations.

For the published T229 commit, the [host preflight](PREFLIGHT.md) traces
the four control inputs and maps reported test scope to outstanding checks.

## T199 handoff

Target [Verification v1 at 8190d326](https://github.com/Indenex-Studio/council/tree/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1).
The integration boundary is one UTF-8 JSON document.

* Exit 0 on `plan` writes the bare [v1 plan](examples/plan.json) to stdout.
  Use the T199 plan validator directly. The observer will still need evidence
  for every required ID. Never use the example as evidence.
* Exit 2 for incomplete planning writes **nothing** to stdout. The local
  [deferral diagnostic](examples/deferred.json) on stderr lists outstanding
  checks. It is outside v1. Do not send it to the observer or substitute
  an earlier plan. Recompute with complete, independently pinned inputs.
* `recipes` describes the fixed definitions separately. It is outside v1.
  A null argv means an external requirement with no worker command.
* `advisory` takes exactly the same pins as `plan`. It emits a local
  comparison document, outside v1. Never submit it to the observer.

The fixture pins Studio PR #3, base `7c9a347`, head `5d08f5ff`, merge
`6100034d`, tree `4f58fd8f`. Divergence selects the whole catalogue.
Its four **synthetic** input digests are SHA-256 of compact sorted JSON
`{"fixture":"council-pr3","input":"NAME"}` (UTF-8, no LF), prefixed with
`sha256:`. NAME is `policy`, `environment`, `toolchain` or `dependencies`.
This demonstrates wire compatibility only. No actual policy, installed
dependencies, native build or trusted evidence is asserted.

## Offline CLI

Use Linux with `memfd_create`, Python 3.10+ standard library and Git supporting
`--no-lazy-fetch` (tested with /usr/bin/git 2.47.3). **Run a separately
reviewed, immutable copy of adapter.py outside the candidate.** Use
isolated Python so candidate modules and PYTHONPATH cannot supply imports.
Only the trusted caller may choose the adapter, Git repository, pins and
profile. Do not run a PR's copy, even with a trusted policy digest.

```sh
python3 -I -B /trusted/council/adapter.py recipes
python3 -I -B /trusted/council/adapter.py plan \
  --repo /trusted/studio-council \
  --base "$BASE" --head "$HEAD" --candidate "$INTEGRATION" \
  --policy-revision "$POLICY" --environment "$ENVIRONMENT" \
  --toolchain "$TOOLCHAIN" --dependencies "$DEPENDENCIES"
```

* Use a complete local Studio Council clone with trusted Git metadata.
  `--repo` defaults to the current directory. The caller verifies repository
  identity and rechecks all pins for freshness before using an observation.
  The adapter does no network lookup, fetch, checkout or working-tree scan.
* Supply full lowercase Git IDs (40 or 64 hex digits matching the repository).
  Base and head are commits. Supply the actual candidate as an explicit
  tree, the merge commit with parents exactly [base, head], or the head
  commit for a fast-forward. The caller must establish tree provenance.
  A tree has no parents. Squash, rebase and other strategies require an
  independently confirmed integration tree. Never infer the candidate.
* Supply four independent `sha256:` digests with 64 lowercase hex digits.
  Policy identifies the externally reviewed adapter, selection rules and
  recipe contract. Environment covers the complete execution profile
  (image, OS, target, environment variables and isolation). Toolchain pins
  the exact Git, Python, Node, npm, Rust, Cargo, frontend, Tauri and native
  build tools. The dependency digest covers the locked snapshot
  including npm modules, Cargo sources and native libraries. Include the
  external review and release profiles where required. Mutable labels and
  lockfiles alone cannot identify installed bytes.
* Digests are supplied expectations. The adapter checks format, rejects
  zero pins and never authenticates an input. If the caller cannot establish
  all required inputs, withhold the missing pins and defer. Never issue a
  policy revision from the candidate or copy a digest out of a result.

## Selection and limits

Git reads object types, ancestry and NUL-delimited tree entries, including
modes and object IDs. The adapter never evaluates project scripts, adopts
candidate policy or executes recipe argv. Both `plan` and `advisory` require every
distinct blob in the base, head, common ancestor and candidate trees to be
locally readable, including unchanged files and link contents. Gitlinks
refer to commits and the adapter does not enter submodules.

A single offline `git cat-file --batch` reads the raw blobs. The planner
checks the response order, type, size, framing and Git object ID against
each payload. A missing object can produce a successful Git exit with a
`missing` record. This still defers the entire observation with empty stdout.
The subprocess disables lazy fetches, replacement objects and transports.
Blob bytes stay in memory and are never printed.

Each Git call has a three-second deadline. Stdout is limited to 2 MiB
per call except for the blob batch, which allows 16 MiB including framing.
Exceeding a limit, unavailable pins, ambiguous ancestry, shallow history,
type or parent mismatches and inspection failures defer. Readability at
planning time cannot establish reproducibility, executor identity or
artifact integrity.

Selection takes the union of base→head, merge-base→head and base→candidate
changes and adds prerequisite checks transitively. The catalogue order is
topological. The first applicable reason is recorded for each check.
Exclusions describe shadow selection only.

| Changed input | Required coverage before prerequisite expansion |
| --- | --- |
| Markdown, including ordinary prose | Full catalogue |
| Rust backend | Integration, native build and security review |
| Store, except signoff | Backend plus migration tests and frontend build |
| Access and execution boundaries, including workers, signoff, Remote, backup, paths, Markdown rendering and the service worker | Full catalogue |
| Frontend runtime or public assets | Frontend and native builds, security review |
| Frontend tests | Type checks, Vitest and security review |
| Rust tests, fakes or embedded JSONL samples | Integration and security review |
| Generator, commands, generated dispatch, shared API/mock, update controls, startup, manifests, locks, build configs, verification, CI or unknown paths | Full catalogue including external release verification |

The generator controls desktop-only update operations. npm changes can
affect Rust because the artifact protocol embeds Mermaid. Native Tauri
builds embed Vite output. Backend settings and MCP setup expose automatic
updates. Security review covers process launch, worker permissions, MCP,
GitHub writes, Remote pairing, rendering, storage and update boundaries.

Divergence, empty comparisons, additions, deletions, renames, mode changes,
changed links/gitlinks, executable docs and unusual path bytes also require
full verification.

There is no Markdown exemption. A regular 100644 file may contain code
or feed an unchanged build script, Rust `include_str!` or frontend import.
Neither the filename, mode nor a content scan establishes non-consumption.
The planner has no independent proof of that property. Even an ordinary
README change therefore keeps all ten checks. Revisit the reviewed mapping
whenever the project structure or execution model changes.

## Recipe and fingerprint contract

`recipes` exposes each ID's version, platform, input areas, working
directory, literal argv, dependencies and required artifact IDs. The input
areas explain selection. Every fingerprint conservatively binds the entire
candidate and revision tuple, even for narrow selections. No cache or
cross-revision reuse is implemented.

All commands are descriptions for independent evaluation on isolated
Linux x86-64 with pre-provisioned inputs. The release workflow currently
uses Ubuntu 24.04, Node 22 and stable Rust with GTK/WebKit, Vulkan and
GStreamer. Treat project code, build hooks and tests as untrusted.
The planner authorizes no execution. No live devices, accounts, model
calls, secrets, network access or ignored tests belong in worker checks.

* `remote.dispatch` describes the generator's read-only comparison.
  `rust.lib` includes the repository's own generator test.
  `rust.integration` expects fake CLIs and SSH. `store.migrations` must
  actually run the schema tests for prior-version upgrades and idempotence.
  An empty filtered run does not verify migrations.
* `frontend.check` and `frontend.test` gate `frontend.build`. Its
  `frontend.dist` artifact is the complete dist directory as a single
  uncompressed POSIX tar archive (sorted relative file paths, zero mtime
  and numeric owner IDs, no links). `native.build` independently rebuilds assets via
  Tauri's beforeBuildCommand and produces `native.council-linux-x86_64`,
  the raw `src-tauri/target/release/council` executable.
* `security.review` requires an independently supplied candidate-bound
  `security.report`. `release.verify` requires the external release
  process's own `council-linux-x86_64`, detached `council-linux-x86_64.sig`,
  `council.png` and `latest.json`. Verify candidate, version, platform,
  update URL, public key and signature consistency externally. Both
  requirements have null argv. No worker signs, publishes or installs.
  Missing external evidence leaves verification outstanding.

For reproducible expectations, `inputs_for` uses H(x) = SHA-256 over
UTF-8 JSON with sorted keys, ASCII escaping, compact separators and no
trailing LF, formatted with the `sha256:` prefix.

| T199 input | Expected value |
| --- | --- |
| source_tree | H({base, head, candidate, git_tree}) using full pins and resolved tree |
| dependencies | H({snapshot, gates}) using the dependency digest and a map of direct prerequisite IDs to fingerprints |
| environment, toolchain | Supplied profile digests |
| flags | H({cwd, argv}) |
| recipe | H({policy_revision, check_id, definition}) with the complete entry from `recipes` |

The input fingerprint is H(the six-field map). All current dependencies
are ordering gates without output artifacts. No check consumes another
check's binary or dist bytes. Adding an artifact-producing prerequisite
defers the entire plan until independently verified bytes can be bound.
Expected inputs cannot substitute for actual run measurements. T199 still
requires independent result authentication and artifact digest and size
checks. Keep generic evaluation and trust providers outside this directory.

## Advisory comparison

Run `advisory` in place of `plan` separately for each exact candidate.
Compare `aggregate` (H of the complete plan, resolved git_tree and profile)
and `required_checks` first. Only compare `independent_input_keys` by ID
when both sides supply a key. Missing keys offer no evidence of equality.
Nothing in this output can suppress a requirement or authorize reuse.

All ten **v1** input fingerprints include the full revision tuple and tree.
The version bump moved base and candidate, changing every source_tree digest.
Gate fingerprints also propagate changes through dependencies. The local
comparison leaves those v1 fields and the exact aggregate intact.

Only standalone `remote.dispatch` has a separate advisory key. Static
inspection of the generators at `6100034d` and `ae45653d` found the same
read set under `--check`. The latter adds clipboard_image to the desktop-only
list. Each imports os, re and sys and reads commands.rs and remote/dispatch.rs.
The advisory source hashes all three raw blobs by SHA-256 with their exact
paths, regular 100644 modes, repository and scope version. All other inputs
still bind the recipe, flags, platform, policy and complete profile.
Only the advisory comparison derives a separate key from these three blobs.
Unrecognized generator bytes, missing entries, links, submodules, tracked
attributes or unsupported invocation shapes suppress the key. Failed Git
reads defer the diagnostic.

This assumes isolated materialization of raw Git bytes, no filters or
untracked overlays, and identical pinned interpreter, standard library,
site configuration, locale and encoding. None is attested here. The other
nine recipes can involve project-controlled build code, tests, dynamic
imports, review or release inputs. Their independence is unproven. Even
a matching generator key leaves those requirements and the standalone
check outstanding. No result reuse was attempted.

### Historical comparison at 4830cc93

These timings predate full blob validation. The observations used one
fixed synthetic profile. Each row had a distinct aggregate. The letters
label equal standalone Remote keys in this sample only.

| Candidate | Selected | Remote key | Advisory median |
| --- | ---: | --- | ---: |
| PR #4 `ae45653d` on `6100034d`, tree `a31c8d4c` | 10 | A | 32.20 ms |
| Same head on `5e27a567`, tree `6d579b9d` | 10 | A | 34.64 ms |
| PR #3 merge `6100034d` on `7c9a347` | 10 | B | 40.10 ms |
| T199 `8190d326` on `7c9a347` | 10 | B | 33.92 ms |

T199 adds 13 files including Python, so it remains fully selected.
PR #4 changed five version files across its two candidate trees. Its later
tree matched the merge preview. All ten exact fingerprints changed, and
one advisory key matched conditional on the same profile. Missing trusted
pins defer planning. No observed check savings follow from these timings
(one warmup, ten timed calls including planning and blob inspection).

## Reproduction and measurements

From the reviewed checkout root, with Studio history already local, run

```sh
timeout 15s python3 -I -B scripts/verification/council/test_adapter.py -v
timeout 15s python3 -I -B scripts/verification/council/test_adapter.py --measure
```

Tests use in-memory records and read-only Git objects. The optional
schema test uses an existing jsonschema installation and the exact T199
Git object. It reads the schema as data and skips if unavailable.
All 22 tests ran here, including that test with jsonschema 4.26.0.
No packages were installed. No application tests, generators or builds ran.

The historical README edit at `77bd4e9` now selects all ten checks.
Regression tests cover ordinary prose, fenced code, embedded scripts,
unchanged build and import consumers, and absent or corrupt blob data.
A separate RAM-only reproduction used a non-shallow repository with all
266 commits through `6100034d` and three candidate trees differing only
in README.md. Both commands retained all ten checks for prose and embedded
Python. With an absent README blob, both exited 2 with zero stdout bytes.

Studio main and PR #3 merge were both
`6100034d5ae56d49ed46d9d32964db4b0dc84d05`. Base `7c9a347` and head
`5d08f5ff` differ on 41 paths. The proposal from common ancestor
`6e9e121` touched 14, including schema and signoff files. The actual
base→merge change touched 11. Both the merge and explicit merge tree
plans selected all 10 checks with zero exclusions. The merge plan matched
the published fixture. Head alone deferred, as did missing policy or
profile inputs.

| Studio observation | Required / total | Median | p95 |
| --- | ---: | ---: | ---: |
| PR #3 with actual merge | 10 / 10 | 66.35 ms | 78.27 ms |
| Ask UI edit `5b401fa` → `67c8cb6` | 7 / 10 | 49.81 ms | 55.55 ms |

Measured with Python 3.12.14, two warmups and 20 timed observations per
case, nearest-rank p95. Includes argument parsing, local Git subprocesses,
planning and JSON serialization with synthetic profile pins. Excludes
interpreter startup, check execution, schema validation and authentication.
These figures cannot predict CI savings.

## Offline comparison of historical checks

Use a reviewed copy of this directory, including the unchanged adapter
from `b76e2847bddefb11c1a93e49c3d2d0476e58f96d`. Run from the checkout root.

```sh
timeout 10s python3 -I -B scripts/verification/council/compare.py scripts/verification/council/examples/pr4-checks.json
timeout 10s python3 -I -B scripts/verification/council/test_compare.py -v
```

[The PR #4 snapshot](examples/pr4-checks.json) contains the five GitHub check
runs reported for each head by the commit check-runs endpoint with all
attempts requested. The run IDs, app slugs, names, times and conclusions are
historical metadata. No job was launched or replayed. Both heads used base
`5e27a567649e5e0b0af1f81963b48d8fab366190`.

| PR #4 head | Candidate | Analyze jobs | Reported CodeQL verdict |
| --- | --- | --- | --- |
| `ae45653d96e633608c93f4172c44df9ec47e765c` | Preview `62900709047897025c5278ef9d5281cce4d428d9` | 4 successful | [Failure, 156076283030](https://github.com/Indenex-Studio/council/runs/156076283030) |
| `b1dfb2c0c1a6e9ed0bbdbdc510c558392688cdba` | Merge `c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34` | 4 successful | [Success, 156080180191](https://github.com/Indenex-Studio/council/runs/156080180191) |

### PR #4 external requirement

For the two pinned comparisons above, `required_external_checks` contains
one entry, `security.codeql`. It is separate from all ten adapter recipes
and has no worker command. Only the exact `github-advanced-security` app
and `CodeQL` check name at the PR head map to this entry. The four successful
Analyze jobs, a same-named job from another app and `security.review` cannot
satisfy it. A known head or candidate paired with the wrong pins yields
`context_mismatch`. No requirement is inferred for unrelated comparisons.

* `reported_codeql_verdict` summarizes the snapshot. The earlier failure
  remains in `failed_run_ids` and maps to `security.codeql` through
  `mapped_run_ids`. An empty `unmatched_failure_ids` means all failures
  have a matching label or external context. They still count as failures.
* `codeql_verdict` mirrors the external entry's verdict. The CLI reports
  `unknown` for **both** snapshots with reason `no_independent_evidence`.
  The files contain neither authentication nor a validity window. No JSON
  field or command-line option can confer trust.
* An integrating Python caller may pass `codeql_evidence=CodeQLEvidence(...)`
  to `compare()` only after independently authenticating the GitHub source,
  the complete set of attempts and the current record. The caller supplies
  a timezone-aware expiry. Never derive this evidence from the input file.
  This module has no provider client or trust engine. The tests simulate
  this caller and its clock in memory.
* The origin must be `github-check-runs` for Studio Council PR #4, with
  the exact base, head and candidate above. Exactly one completed aggregate
  must match the independently supplied record in every field, including
  run ID, app, name, SHA, status, conclusion and timestamps. Start must
  precede or equal completion, and completion must be at or before the
  current time and before expiry. Only an unexpired record can report
  `success` or `failure`. Missing, ambiguous, conflicting, stale or
  unverifiable evidence leaves the external verdict `unknown`.

The verdict applies to the head alone. `candidate_verification` remains
`unknown` even with a matched success. This comparison cannot clear CI,
issue a v1 decision or authorize reuse.

### Reading the comparison

* With complete local objects, both pinned comparisons used `local_git`
  and selected all ten recipes. When objects are missing, the reported
  generator and Cargo manifest paths still trigger the full catalogue.
  `full_catalogue_from_reported_paths` labels that projection. Partial
  paths can never establish exclusions. If they cannot establish the
  full catalogue, selection is `unknown`.
* No GitHub job matched a planned recipe ID. The comparison records only
  literal job-name overlap for `github-actions`. Even a matching name says
  nothing about argv, environment, artifacts or a different candidate.
  All ten recipe outcomes are unknown here. Trusted profile and policy
  pins and authenticated candidate results are absent.
* Raw observations group attempts by head, app and exact name. Any
  failure, timeout or startup failure survives retries. Reported success
  requires all attempts to be completed successes. Missing, skipped,
  pending or otherwise inconclusive checks remain unknown.

### Supplying other local observations

Use the example's JSON array format, one entry per Studio head. Keep full
40-character repository pins, include all attempts and preserve the run's
own `head_sha`. Use `[]` for unavailable path witnesses and set both
`total_count` and `check_runs` to null for unavailable checks. Keep
`synthetic` and `github-check-runs` origins in separate files. The origin
is a caller declaration, never authentication. The CLI accepts up to 16
entries in 256 KiB and rejects mismatched heads, duplicate run IDs within
a head and count mismatches. Exit 0 means the comparison ran, even with
observed failures. Exit 2 means the snapshot could not be compared.

## Rollback

To disable historical comparison, stop invoking `compare.py`. To disable the
separate input comparison, stop invoking `advisory` and discard its output.
To disable the entire pilot, stop invoking the adapter and discard shadow
output. Earlier revisions lack the blob and Markdown safeguards. There is
no persistent state, scheduler, CI configuration or approval change to undo. If removal
is desired, revert only the changes under `scripts/verification/council/`.
