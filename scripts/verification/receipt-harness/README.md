# Offline receipt harness

## Consolidated offline shadow evaluation

Run one observation from the Council root. Use a trusted Git object store
with the five commits below, an installed toolchain and the existing offline
Cargo cache. Keep the executable RAM scratch directory outside any candidate
checkout. The command builds only a disposable evaluator binary.

```sh
python3 -I -B scripts/verification/receipt-harness/evaluate_shadow.py --repo /path/to/studio.git --scratch /dev/shm
```

* Append `--target-repo /path/to/complete.git` when T229 history lives
  separately. The default is the pin store. Only T214 reads the candidate
  metadata and Git blobs. No checkout or recipe execution occurs.
* Append `--plan /path/to/plan.json` and repeat `--result /path/to/result.json`
  for separate untrusted v1 documents. Keep their exact UTF-8 bytes. The
  private process receives generated file names and a count. A result needs a
  plan. Use regular files up to 1 MiB each and at most ten results totalling
  up to 8 MiB. Repeated documents remain separate. No input can supply an
  approval, trusted runner, target, current plan, receipt or review.
* The command emits one redacted JSON report. Exit **2** (`missing`) signals
  missing local prerequisites. Exit **3** (`blocked`) covers disconnected
  eligibility, invalid input or evaluator failure. Check `reason`, `rust` and
  the per-module observations. Only `rust: evaluated` indicates a completed
  native observation. Preparation, planning inspection and native execution
  times are separate. An unstarted stage has null timing.
* These outcomes always retain existing CI and review. The offline command
  cannot issue a pass, authenticate a failure or write a production decision.

| Module | Frozen Studio commit | Offline role |
| --- | --- | --- |
| T214 | `beab3dc043bea1876646ff53ac607a363ee48b2e` | Check the fixed shadow request, withhold control pins and use the T229 outer adapter below |
| T217 | `1ebf8a45d9d6030d57c1700262d967df6f293d5a` | Check exporter groups and gaps, require the disconnected pilot to return `Unavailable` |
| T216 | `c0110adb78f91c03802d4dcd7e27e3bae02203df` | Recover an empty in-memory SQLite slot, require `FormalReviewRequired` for an advisory |
| T202 | `9860ec139f35c56f5e17843d5cb32c72f8b026c5` | Evaluate supplied bytes without attestations or trusted inputs, report `missing_plan` if absent |
| T225 | `1ef457e53618244563b11cb239f9a64f2848966b` | Evaluate the disconnected host with no authenticated current target or enrolled journal |

T217's execution blob is unchanged from the earlier harness. Its measurement
exporter (`90772e33b12d1fb9d71a3925f70a0bd6b05d6161`) defines unsigned
records. T214 at this pin lacks the preflight Host interface that export
requires. The command reports that gap and never calls a collector or
fabricates an enrollment. Reuse of the runtime source loader, bridge,
SQLite lock checks and frozen build preserves the earlier fixture pins.
No old test selectors are invoked.

For bounded regression checks, run
`python3 -I -B scripts/verification/receipt-harness/test_evaluate_shadow.py --repo /path/to/studio.git`.
The six Python cases need only local source objects. A seventh case builds
once when the compiler is present and checks a missing plan, absent results,
forged success and malformed input. A skipped native case leaves Rust
behavior unverified.

## Original receipt tests

From the Council root, run the following with Python 3.11 or newer.

```sh
python3 -B scripts/verification/receipt-harness/run.py
```

This is a local observation of synthetic tests. A pass grants no approval, worker
authority, or publication eligibility. The harness does not register a module,
start Council, run its app build, contact a model, or fetch missing inputs.

## Local inputs

Use a Linux x86-64 GNU host with Git supporting `--no-lazy-fetch`, GNU
`/usr/bin/printf`, a C linker (`cc`), installed Cargo and rustc, and an
already populated Cargo cache. The reference run used Git 2.56.1, GNU
coreutils 9.7, GCC 14.2.0, rustc 1.90.0 and Cargo 1.90.0. The active toolchain
must already be available from a fresh scratch directory. Set `CARGO_HOME`
if the offline registry index and cached crates are outside the default location.

The default repository is the checkout containing the script. Use
`--repo /path/to/local/council.git` for a different checkout or bare repository.
It must contain the following commit trees, blobs, and their shared
`src-tauri/Cargo.lock` blob `c0c13c10252d5fa5a394a54ad0dfa26075ac9331`.

| File under `src-tauri/src/optimization/` | Commit | Blob |
| --- | --- | --- |
| `execution.rs` | `9c767368a27df7d69efb3fc731597293db3b19f2` | `74e73d42356cd464bb190dfd8cff42eea8a5c0f8` |
| `evidence.rs` | `9860ec139f35c56f5e17843d5cb32c72f8b026c5` | `15d8a846b9d1e18b49fb9725537a6db79bf52f46` |
| `cloud_review.rs` | `19132d61abb1785bf395dc7085ffa9a94b952fbd` | `3bef860807762f5374720e3857074114e6ce1931` |

Git resolves each path at its commit with replacement objects and lazy fetching
disabled. The runner rehashes the blob bytes. Branch tips and working files are
unused. In the disposable crate a single test-only `include!` inside
`execution::tests` gives the synthetic cases access to the private fixture.
The evaluator and review modules are unchanged.

The standalone manifest pins serde 1.0.230 (derive), serde_json 1.0.157,
sha2 0.10.9 (no default features) and uuid 1.29.3 (v4). In scratch only,
`cargo update --workspace --offline` reduces the app lock. All 36 dependency
records, including target-specific metadata, must match original names,
versions, sources and checksums. The reference Linux build used 23 cached
crates. Cargo checks metadata and compiles the test library with `--frozen`.

## Bounds and results

Use `--scratch DIR` to choose an existing writable, executable directory.
The default is `/run/media/system/NVME2TB/WAR/council-test` when present,
otherwise `/dev/shm`. Use an executable tmpfs for RAM-only operation. The runner
removes its private subdirectory on exit. Tool and Git calls have 5 seconds
each, offline resolution and metadata have 30 seconds each, and compilation
has 90 seconds with two jobs. One serial test process has 30 seconds wall time,
25 CPU seconds and a 1 GiB address-space limit.

A zero exit requires the 9 execution tests, 13 cloud review tests and 3 handoff
tests to pass individually with a matching final summary. The 27 evaluator
unit tests are filtered out. The synthetic cases call `evidence::evaluate`
with the controlled process bytes, independently supplied inputs, a scoped
output and no approval.

* Exit 0 with a receipt reuses one component and still requires independent approval.
* Exit 1 blocks even when stdout claims success.
* Passing bytes without a receipt have a missing attestation and allow no reuse.

The JSON result separates `preparation_seconds` (including compilation) and
`execution_seconds` (null when skipped). Only `status=passed` exits zero.
Missing tools and local inputs return `missing_tool` and `missing_input`.
Pin mismatches, build failures, timeouts, incomplete results and failed tests
also exit nonzero.

## Runner fixtures

```sh
timeout 30s python3 -B scripts/verification/receipt-harness/test_run.py -v
```

These tests create a tiny local Git tree and simulate Cargo and libtest.
They check cleanup, failure and zero-test handling without compiling Rust.

## T229 outer handoff

For this target use the reviewed `council.shadow.v1` adapter from T214
`beab3dc043bea1876646ff53ac607a363ee48b2e`. The harness verifies the
`SHADOW.md`, script, local imports and example blobs in `shadow_handoff.py`.
It stages the scripts in a private directory outside the candidate. Never
run a candidate copy or give a worker access to this directory.

| Request pin | Value |
| --- | --- |
| Repository | `Indenex-Studio/council` |
| Base and sole parent | `c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34` |
| Source and fast-forward integration commit | `f0182ad1004d7389a40914137f0d1154fd5c6a6a` |
| Expected tree | `385db68ae4b73be71bec5010d9935b480f521e1c` |
| Fixture revision and synthetic reports | `null` and `[]` |

The published T208 example shares this tree but has different source and
integration pins. Never reuse its response. The default command below
inspects local Git metadata and blob identity once. It withholds all control
digests, launches no recipe and prints only a redacted diagnostic. Exit 2
means a verified deferral. Exit 1 means no verified observation. The target
repository must have complete history. Omit `--target-repo` if both Git
stores are the same.

```sh
python3 -I -B scripts/verification/receipt-harness/shadow_handoff.py --repo /path/to/pins.git --target-repo /path/to/studio.git
```

### Host integration

Use `shadow_handoff.prepare(repo, work)` for the trusted scratch crate,
keeping its private directory intact until the observation ends. The
outer adapter retains the earlier v1 and lock pins. It uses Linux
`/usr/bin/python3` in isolated mode. No JSON field supplies host authority.

1. Call `shadow::inspect` with the trusted absolute repository path and
   independent protected policy, environment, toolchain and dependency
   digests. Pass `None` when any is unavailable. The reviewed command
   receives the fixed request over stdin. Its response must match every
   target pin, exit status, control diagnostic, gate and fallback field.
2. The T214 revision leaves CodeQL applicability unknown for T229. This
   requires existing CI and review even with four digests. A different
   response alone cannot change this rule. Establishing applicability and
   authenticating the exact CodeQL context remain host work.
3. For an eligible inspection, `Inspection::plan()` borrows the exact UTF-8
   object token inside the response. Preserve that byte sequence including
   indentation and escapes. Never reconstruct the standalone plan by
   formatting JSON or appending a newline. The envelope carries no results.
4. After the wait, independently refresh controls and the locked host
   snapshot. Consume the inspection once with `Inspection::evaluate`, the
   submitted bare plan, separate original result slices and the trusted
   inputs described below. A deferral or mismatch invalidates the proposed
   plan while still delivering independent failures to the existing bridge.
   Never substitute a cached plan or infer authority from synthetic reports.

### Isolated selectors

These commands use pinned local sources. Neither inspects or tests T229.

```sh
python3 -I -B scripts/verification/receipt-harness/test_shadow_handoff.py --repo /path/to/pins.git
python3 -I -B scripts/verification/receipt-harness/shadow_handoff.py --tests --repo /path/to/pins.git --scratch /dev/shm
```

The first runs eight Python response fixtures. The positive byte extraction
case uses a distinct mock target and profile. The second requires cached Rust
tools, an executable RAM mount and the earlier bridge pins. It selects only
`shadow::tests::exact_plan_and_separate_results` and
`shadow::tests::missing_profile_preserves_authenticated_failure`, with
66 earlier tests filtered. These fixtures exercise data transport and
failure handling only. The harness supplies no live executor, authenticated
review or approval, protected registry or production journal.

## T214 runtime evidence bridge

The offline host calls one Rust entrypoint in the staged crate. Only the two
fields of `Candidate` cross the untrusted boundary. Pass the original UTF-8
bytes of the bare T214 plan and a slice of separate T199 v1 result documents.
Preserve whitespace. A deferred plan, advisory comparison, check summary, log
or worker-supplied authority field cannot supply a receipt.

```rust
let verdict = bridge::evaluate(
    bridge::Candidate { plan: submitted_plan, results: submitted_results },
    observations,       // Option<bridge::Observations<'_>> from the trusted host
    &mut scoped_cache,  // T202 BlobCache
    &mut journal,       // T225 Storage
);
```

Keep the staged Rust crate inside the trusted process. T214 is an external
byte producer. Do not load candidate code into the crate, accept a serialized
host snapshot or expose a flag for trust. The pinned T217 backend has no live
transport. Only the Linux test fixture produces pending capabilities here.

1. Independently resolve the current plan, exact target, generation, clock,
   worker, policy, CI availability, reviews and external approval. Hold the
   registry lock through evaluation and acknowledgement. Unknown authority
   supplies `None`. With a known target, preserve independent CI and review
   failures even if there are zero runs. Supply only current authenticated
   approval and review records. Never approve a returned aggregate.
2. Supply at most one independently authorized latest grant per check, with
   its T217 `Pending`, expected executor and run ID, canonical principal,
   expiry, six independent input measurements and optional reuse cost.
   Resolve conflicting grants before constructing the map. Queue failures
   separately under T225's storage contract. Never rely on map overwrite
   order or infer identity from wire provenance. Use ten checks at most
   and limit each document to 1 MiB before allocating it.
3. The bridge consumes the pending capabilities in nested handoffs. T202
   parses the authenticated time window and evaluates the original batch
   under the current plan even when the submission omits a failed check.
   Only a byte-exact plan and matching multiset of results can project a
   complete T202 ready decision to T225. T225 checks the reviews, approval,
   receipts and durable checkpoint. After a wait, restart or ref change,
   reacquire the entire observation and reconcile outstanding failures.
4. Serialize only `Verdict`. Unknown trust, missing results and unverified
   submissions require `existing_ci_required`. Applicable authenticated
   failures remain `blocked`. Even `shadow_ready` leaves existing CI, the
   separate head-only CodeQL requirement and owner decisions in force.
   Never cache a verdict or use it to publish, merge or authorize a check.

### Offline staging and shared verification

`bridge.prepare(repo, work)` stages the private sibling modules in an empty,
disposable directory. It verifies the T217 and T202 pins above and the
T225 `1ef457e5` checkpoint pin below. It adds one accessor to T202 in scratch
to read the strict result parser's time window. The new selectors reuse
T217's synthetic process only. They do not launch any recipe in the plan.

| Source | Commit | Inputs checked by `bridge.py` |
| --- | --- | --- |
| T214 | `048711c1281f30b01fe1bac2909250ddf8cd9a41` | Adapter, bare plan and deferral examples |
| T199 | `8190d326fa1348724210f754a79a8094839ee63b` | Plan and result schemas, bare result example |

The script pins each blob and the original application locks. Run only the
new selectors with the existing offline cache and an executable RAM directory.

```sh
python3 -B scripts/verification/receipt-harness/bridge.py --repo /path/to/local/council.git --scratch /dev/shm
```

Append `--check-only` for local pin, envelope and selector checks without
Rust. Status `prepared` leaves `execution_seconds` null. The verification
command reports preparation and execution separately and suppresses raw
diagnostics. A test pass requires all eight exact selectors below with
the prefix `execution::tests::bridge_tests::` and 58 earlier tests filtered.

- `altered_incomplete_or_duplicate_submission`
- `authenticated_failure_survives_omission`
- `bare_envelopes_without_capabilities`
- `complete_authenticated_batch`
- `independent_failure_survives_missing_results`
- `lost_ack_never_predicts`
- `missing_or_nonindependent_approval`
- `revoked_or_wrong_grant`

The fixed mock approval covers T217's controlled GOOD result and generation 7
only. The synthetic transaction checks the acknowledgement boundary. Storage
recovery and real authentication remain separate host responsibilities.

## SQLite reopen and crash regression

Use the following command for the **five new Rust tests only**. The launcher supplies
all five exact selectors and checks that 78 other tests were filtered out. It does
not run the in-memory checkpoint cases or either standalone suite.

```sh
python3 -B scripts/verification/receipt-harness/sqlite_fixture.py
```

The checkout or `--repo /path/to/council.git` must contain the T217 and T202
objects above, T225 `1ef457e53618244563b11cb239f9a64f2848966b` (eligibility
blob `b9050610d609822c01a855e45ec354589fac88fe`) and T216
`c0110adb78f91c03802d4dcd7e27e3bae02203df` (cloud review blob
`660ea708587606a12a821e2961adc3ad690ed3a1`). T216 shares T217's application
lock. The scratch manifest adds only `rusqlite =0.37.0` with bundled SQLite.
Its 14 additional pinned dependencies, Cargo registry index, C tools and Rust
toolchain must already be cached or installed. No other profile selects them.
Append `--check-only` to verify the Git objects and stage the sources without
compilation. The resulting `sources_staged` status says nothing about Rust
compilation, cache availability or test results.

| Exact Rust selector | Regression |
| --- | --- |
| `execution::tests::interop::sqlite_commit_before_lost_ack` | A committed write stays quarantined until the exact revision is reconciled. Fresh evidence must still be evaluated. |
| `execution::tests::interop::sqlite_failed_revocation_redelivery` | A failed write and a later lost acknowledgement preserve pending failure delivery. Redelivery disables the original scope. |
| `execution::tests::interop::sqlite_missing_and_rewound_journal` | Reopening cannot create a missing journal or accept a stale snapshot. The intact snapshot permits reconciliation. |
| `execution::tests::interop::sqlite_foreign_scope_replay` | Equal counters cannot conceal a transplanted history row. |
| `cloud_review::tests::sqlite_stop_redelivery_after_restart` | A failed Stop, independent intent and journal digest survive reopen. Redelivery fences the old generation and only a fresh handoff can yield an advisory. |

For a separate local SQL check using Python's SQLite 3.37+ and no Rust, run

```sh
timeout 20s python3 -B scripts/verification/receipt-harness/test_sqlite.py -v
```

The Python tests share the T225 schema and transaction triggers with the Rust
adapter. Two child processes exit abruptly with open connections, immediately
before or after commit. The Rust tests inject failures at the interface and
reopen files. Only the Rust tests call the eligibility and review interfaces.

Every database belongs to a new disposable fixture directory. The registry and
replaceable journal occupy separate SQLite files. The attached transaction uses
rollback journals and FULL synchronization. A second transaction verifies the
committed state on reopen. Recovery never enrolls an absent scope or silently
clears pending failures. The T216 case uses separate review and coordinator files.

Authentication, approval and confirmed failure events are synthetic. SQLite
exercises local persistence only. These tests cannot establish production
authority, recovery from simultaneous rollback of both files, or power-loss
durability. RAM-backed scratch survives a child process exit only while the
environment remains available.

## Current T225 checkpoint contract

The superseding eligibility pin is commit
`1ef457e53618244563b11cb239f9a64f2848966b`, blob
`b9050610d609822c01a855e45ec354589fac88fe`. Both eligibility revisions use
application lock blob `ff5bf64ff8acae75d7ca167daeb8c24dbf7bd85c`.
The execution, evidence and harness dependency pins above still apply.

Check only the local sources, selected cases and mock checkpoint data with

```sh
python3 -B scripts/verification/receipt-harness/interop.py --checkpoint --check-only
```

The shared Rust run uses

```sh
python3 -B scripts/verification/receipt-harness/interop.py --checkpoint
```

Both commands accept `--repo /path/to/council.git`. The current profile stages
only `checkpoint.rs` as the storage adapter. Its report identifies the contract,
commit and blob. It requires four distinct checkpoint test names and 58 filtered
tests. A missing pin stops preparation. Historical summaries and the Python
`fixture_consistent` result cannot satisfy the Rust check.

| Boundary | Expected behavior |
| --- | --- |
| Scope continuity | `checkpoint.json` supplies independent host and journal records for the same project, trust domain, repository, nonzero epoch and revision. Missing or divergent records block storage. Only an enrolled intact scope can report `Unseen`. |
| Commit and acknowledgement | T225 runs its transition once on the prior state. The simulated write advances the revision once. Only a matching acknowledgement for that scope, epoch and next revision can yield a prediction, even for a previously predicted row. |
| Lost history or response | Conflicting rows, pending failures and uncertain writes block prediction. A lost or stale acknowledgement may follow a committed mock write. That observation must still block. |
| Fresh evidence | Every scenario starts a new T217 pilot and re-evaluates T202 within the handoff. Only the final ready result reaches prediction. Previous history cannot replace approval, a valid lease or intact artifact bytes. |

The Python check rejects ten altered checkpoint inputs. The Rust adapter models
one synthetic target in memory. It cannot establish durable commits, independent
production authentication, restart recovery or failure redelivery. After any wait
or restart a real host would need to reauthenticate the entire batch and reconcile
uncertain storage and outstanding failures before attempting another prediction.

## Frozen eligibility interoperability fixture

The original command below retains T225 `469a6f05` for historical comparison.
Its results apply only to the frozen storage interface.

Run only the four T217 → T202 → T225 cases from a checkout containing the pinned
Git objects and the offline prerequisites above.

```sh
python3 -B scripts/verification/receipt-harness/interop.py
```

For a separate local Git object store, append `--repo /path/to/council.git`.
With no Rust installation, append `--check-only` to verify the pins, stage the
crate, compare the mock inputs against T217's golden result and reject five
deliberately mismatched inputs. A `fixture_consistent` result leaves
`execution_seconds` null. Only the Rust command can report four tests passed.

This entry point uses the exact execution and evidence commits and lock above.
It omits T216. The frozen T225 module is
`src-tauri/src/optimization/eligibility.rs` at
`469a6f05e791464e929877cc6455165084c5ef75`, blob
`ce96a86deebbd99f52a50dd8cb1dc6bd562766b8`. Its application lock blob
`ff5bf64ff8acae75d7ca167daeb8c24dbf7bd85c` is checked separately.
Eligibility uses only the standard library. The original dependency pins and
the original `run.py` test selection remain unchanged.

* `interop.json` supplies a mock repository, revisions, protected policy bytes,
  expected output, clock and distinct actors. The mock executor principal is
  assigned before launch independently of the result's executor label.
* Inside T217's single-use handoff, a test-only accessor in scratch reads the
  completion and expiry parsed by T202 from the original bytes. They must match
  the receipt completion and the pre-execution grant expiry. T225 receives the
  derived Unix millisecond deadline.
* T202 first evaluates with no approval. The aggregate alone leaves T225
  requiring existing CI. The second evaluation uses a separate synthetic
  approval with the same aggregate and deadline supplied to T225. Only a
  complete ready result projects to T225's ready evidence.
* The matched fixture expects `ShadowReady` with an in-memory mock journal.
  Controls change the repository, policy, receipt binding, principal, timing,
  approval and artifact. Each negative observation must leave the journal empty.

The runner selects four exact test names and requires 52 filtered tests.
No previous unit or handoff suite runs. Mock review records, CI availability,
identity, approval and storage exercise the interfaces only. They establish
no authenticated production identity, durable decision or publication right.
