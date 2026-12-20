# Council shadow planner

**Observation only.** Existing CI, review, update and release requirements
remain authoritative. A plan confers no permission and supplies no results,
trust, decisions or approvals. Only the Council adapter lives here.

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

The fixture pins Studio PR #3, base `7c9a347`, head `5d08f5ff`, merge
`6100034d`, tree `4f58fd8f`. Divergence selects the whole catalogue.
Its four **synthetic** input digests are SHA-256 of compact sorted JSON
`{"fixture":"council-pr3","input":"NAME"}` (UTF-8, no LF), prefixed with
`sha256:`. NAME is `policy`, `environment`, `toolchain` or `dependencies`.
This demonstrates wire compatibility only. No actual policy, installed
dependencies, native build or trusted evidence is asserted.

## Offline CLI

Use Linux, Python 3.10+ standard library and a system Git supporting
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
modes and object IDs. It never evaluates project scripts, reads a candidate
policy or executes recipe argv. Each Git call is limited to three seconds
and 2 MiB of stdout. Unavailable pins, ambiguous ancestry, shallow history, type
or parent mismatches and inspection failures defer. Blob availability,
build reproducibility, executor identity and artifact integrity remain
unverified.

Selection takes the union of base→head, merge-base→head and base→candidate
changes and adds prerequisite checks transitively. The catalogue order is
topological. The first applicable reason is recorded for each check.
Exclusions describe shadow selection only.

| Changed input | Required coverage before prerequisite expansion |
| --- | --- |
| Rust backend | Integration, native build and security review |
| Store, backup or paths | Backend plus migration tests and frontend build |
| Remote service, client or service worker | Dispatch, integration, frontend and native builds, security review |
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
changed links/gitlinks and unusual path bytes also require full verification.
Only changes confined to the four listed prose files in `select_checks`
can yield an empty plan. T199 cannot report that selection ready.
Classification uses paths and tree metadata. It cannot infer new semantic
dependencies inside existing files. Revisit the reviewed mapping whenever
the project structure or execution model changes.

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

## Reproduction and measurements

From the reviewed checkout root, with Studio history already local, run

```sh
timeout 15s python3 -I -B scripts/verification/council/test_adapter.py -v
timeout 15s python3 -I -B scripts/verification/council/test_adapter.py --measure
```

Tests use in-memory records and read-only Git metadata. The optional
schema test uses an existing jsonschema installation and the exact T199
Git object. It reads the schema as data and skips if unavailable.
All 12 tests ran here, including that test with jsonschema 4.26.0.
No packages were installed. No application tests, generators or builds ran.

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
| PR #3 with actual merge | 10 / 10 | 28.54 ms | 31.14 ms |
| Markdown.svelte edit `f8bc1d3` → `75728d9` | 7 / 10 | 24.13 ms | 29.95 ms |

Measured with Python 3.12.14, two warmups and 20 timed observations per
case, nearest-rank p95. Includes argument parsing, local Git subprocesses,
planning and JSON serialization with synthetic profile pins. Excludes
interpreter startup, check execution, schema validation and authentication.
These figures cannot predict CI savings.

## Rollback

Stop invoking this adapter and discard shadow output. There is no persistent
state, scheduler, CI configuration or approval change to undo. If removal
is desired, revert only the changes under `scripts/verification/council/`.
