# Offline test environment preflight

This standalone Linux tool inventories Rust or npm lockfiles. For a trusted
runner it can also supply **verified registry archive bytes** to adjacent
requests in one Python process. It never installs, extracts, builds, launches
tools, fetches, edits caches or emits a test result.

## Run from the Council root

Use Python 3.11+ with its standard library. The tests and benchmarks need only
writable RAM in `/dev/shm`. They remove their own private directories.

```sh
timeout 20s python3 -EsB -m unittest discover -s scripts/verification/environment -p 'test_*.py' -v
timeout 20s python3 -EsB scripts/verification/environment/benchmark.py
timeout 20s python3 -EsB scripts/verification/environment/benchmark_scratch.py
```

Read the current checkout without any toolchain or cache access.

```sh
python3 -IB scripts/verification/environment/preflight.py rust
python3 -IB scripts/verification/environment/preflight.py npm
```

Without an independent runner profile each returns JSON and **exits 1** with
`missing_profile`. At Studio `c3c98b56` the Rust inventory has 484 references
and 484 unique archives. npm has 196 references and 195 unique archives.
Pass `--details` to include each algorithm and digest, reference count and
status. No home, PATH, credential, registry configuration or build tree scan
takes place. Only the two named project files are read from the workspace.

## Supplying trusted inputs

A trusted host supplies the profile directly, outside the worker checkout.
For example, given an approved profile at `/run/council/npm.json`, the following
checks two identical npm requests in order.

```sh
python3 -IB scripts/verification/environment/preflight.py npm --profile /run/council/npm.json --profile /run/council/npm.json --details
```

`--workspace DIR` selects the directory containing the two files. Rust defaults
to `src-tauri` with `Cargo.toml` and `Cargo.lock`. npm defaults to the repository
root with `package.json` and `package-lock.json`. Use a stable local filesystem.
Use absolute paths in the profile with no symlinks or `..` components. Files
must be regular with one link. Keep tool files and approved snapshots outside
worker control. Never supply secrets, raw environment variables, home directories
or live caches.

The default JSON object has exactly the following fields. See `benchmark.fixture` for a
complete synthetic example. Obtain pins from a separately approved snapshot.
The host must authenticate the profile and establish version, scope and policy.
A worker-generated file or the observed hashes alone cannot establish trust.

| Field | Required value |
| --- | --- |
| `kind`, `workspace` | `rust` or `npm` and the exact absolute workspace path |
| `project`, `runner`, `trust_domain` | Separate stable host identifiers within the current authorization |
| `target` | Exact platform identifier, for example `x86_64-unknown-linux-gnu` |
| `runner_image_sha256` | Approved runner image digest covering libraries, tool support files and host configuration |
| `policy_sha256` | Approved verification policy digest including recipe, path constraints, features and remaining effective build settings |
| `manifest_sha256`, `lock_sha256` | Expected digests of both files as raw bytes |
| `tools` | Object keyed by `rustc`, `cargo`, `cc` or by `node`, `npm`. Each value has exactly `path`, `version` and `sha256`. Use the real absolute executable path and pinned three-part version, for example `1.90.0`. |
| `flags` | Ordered array of distinct flags. Rust requires `--frozen`, npm requires `--offline` and `--ignore-scripts`. See `OPTIONAL` in `preflight.py` for the small additional set. Unknown flags block. |
| `archives` | Absolute path of a separate, host-owned, read-only archive snapshot |

All SHA-256 fields use 64 lowercase hex characters. The host records the
binding between each tool version and its file. Every request rehashes those
files, including the npm entry point, without executing them. Pin real binaries
instead of version-selecting shims. The tool does not authenticate the host,
measure its image or validate the version label independently. Object key
order is immaterial and flag order matters. For Rust, the two tokens
`["-j","2"]` normalize to `["-j2"]` in place. A single `"-j 2"` string,
other values, repeated or mixed spellings, dangling options and conflicting
feature flags block. No command line is parsed or run.

- Rust supports a single local root and crates.io entries in Cargo lock v3/v4.
  Supply `<name>-<version>.crate` directly under `archives`. Each must match the
  lock's SHA-256 checksum.
- npm supports registry.npmjs.org entries in package lock v3. Use the
  `content-v2` layout under `archives`. For SHA-512 SRI decoded to hex `h` the
  path is `sha512/<h[:2]>/<h[2:4]>/<h[4:]>`. Identical content is checked
  once. An entry with `hasInstallScript` remains opaque bytes.
- Include all recorded archives, even optional and foreign-target entries.
  Missing, writable, corrupt, linked or oversized files block the request.
  The tool does not resolve dependency graphs or infer a platform subset.

## Reuse across fresh workspaces

By default, even a properly re-pinned workspace move starts cold. To authorize
reuse across fresh paths, a trusted host creates a dedicated private directory
and passes it separately as `preflight.Batch(scratch_root=approved_root)`.
Each request still needs its own approved profile with the **exact** child
workspace and three more fields.

| Additional field | Host responsibility |
| --- | --- |
| `original_lock_sha256` | Pin the approved original lock independently of the measured `lock_sha256`. Use the same digest when there is no reduction. |
| `source_sha256` | Measure the exact source snapshot, including any harness edits, for this execution. |
| `run_id` | Reserve a distinct non-secret run identifier. |

Approve the code, host profiles and roots outside the worker. Put tools,
profiles and the immutable archive snapshot outside the scratch root. Reserve
new private direct children, owned by the preflight user like the root
(mode 0700). Keep them stable and isolated throughout each request. The tool
checks ownership, paths, directory identity, and absence of `target` for Rust
or `node_modules` for npm at entry. It cannot enforce host reservations or
measure the original lock and source pins itself. A repeated path, directory
or run ID in the scratch batch blocks. Recheck host authorization on every
request. The profile alone cannot opt into cross-path hits.

The CLI accepts one workspace per profile in order. For example, given two
already prepared workspaces and authenticated profiles, run the following.

```sh
python3 -IB scripts/verification/environment/preflight.py rust \
  --scratch-root /dev/shm/approved-batch \
  --workspace /dev/shm/approved-batch/receipt-A --profile /run/council/a.json \
  --workspace /dev/shm/approved-batch/receipt-B --profile /run/council/b.json
```

### Nested Rust attempts

Council's Rust manifest sits in `src-tauri`, below the checkout root. A trusted
host can separately approve that one layout with
`preflight.Batch(scratch_root=approved_root, nested_rust=True)` or the CLI flag
`--nested-rust` next to `--scratch-root`. Each workspace must then be exactly
`approved_root/<attempt>/src-tauri`. Direct children, other names, deeper paths
and npm block as `unapproved_workspace`. No profile field can select this mode.

All requirements above still apply. The attempt and its `src-tauri` must both be
real directories owned by the preflight user with mode 0700. Symlinks block,
and neither directory may appear twice in a batch, even after a rename or move.
Tools, profiles and archives stay outside the whole scratch root. `source_sha256`
must cover the whole attempt. The host policy must also rule out an attempt-level
Cargo workspace or Cargo configuration, which could redirect builds or output.
This tool does not inspect those parent files.

`dependency_key` additionally binds the nested layout, so it never equals a
direct-child key. Two attempts with matching pins share verified bytes through
one `Batch` but keep distinct execution keys and `src-tauri/target` paths.
`claims.Session` does not accept nested attempts. This option supplies no
production trust or enrollment.

The two SHA-256 keys use separate versioned domains and canonical JSON.

- `dependency_key` covers all default profile fields including lock, manifest,
  tools, target, ordered normalized flags, policy, image and trust scope.
  Scratch mode substitutes the approved root for the exact workspace and
  includes the original lock digest. Only this key can match the archive pool.
- `execution_key` covers the dependency key, exact workspace and output path,
  plus the source digest and run ID in scratch mode. `fingerprint` aliases
  this key for existing consumers. In default mode it identifies only the
  workspace context. No execution, outcome or mutable output is cached.

## Result and lifetime

The CLI emits `requests` in input order. Exit 0 requires all requests to be
eligible for `registry_archives`. Exit 1 indicates a blocked request and exit 2
indicates CLI misuse. Check `reason`, `tool` when present and per-status `counts`.
Byte counters include successful checks and hits on individual objects even
if a sibling fails. No partial set is offered. A fingerprint by itself
confers no eligibility.

A trusted local caller can use `batch = preflight.Batch()` followed by
`report = batch.prepare(kind, workspace, profile_path)` with absolute paths.
On `report["eligible"]`, `batch.inputs` is a read-only mapping from
`algorithm:hex` to immutable `bytes`. Consume only those bytes. Never reopen
paths using this report as proof or reuse test outcomes, binaries, indexes,
extracted modules, writable Cargo homes, `target` or `node_modules`.

Use one batch serially within one authorization. Only the immediately previous
complete request can hit. The scope must match exactly. The tool reopens each
source and checks file identity, length and change times. A change triggers
fresh digest verification. A hit returns the previously verified immutable
bytes. A failure empties the pool. Drop the batch and all caller-held references
on scope expiry, revocation or handoff. Nothing persists across CLI invocations,
worker restarts or cloud machine replacement. There is no eviction or cleanup of
live data.

Limits are 16 requests per CLI or scratch batch, 64 KiB per profile, 2 MiB per manifest or lock,
256 MiB per tool, 2,048 dependency records, 32 MiB per archive and 256 MiB of
unique archive payload per request. Old and new payloads can coexist during a
transition. Caller-held references extend their lifetime.

## Advisory suitability before launch

Studio's registration and service records at `c3c98b56` leave Cargo availability
unknown. See [Producing a named runner inventory](HOST_INVENTORY.md) for the
pinned source audit, minimum host changes and offline decision examples.
The optional [device collector](HOST_INVENTORY.md#offline-device-collector)
measures only approved tool files. Its unsigned output is incomplete for `assess`.

`suitability.assess` is an import-only function for the trusted host.
It checks one named runner. The host supplies the independently authorized
requirements, exact inventory bytes, verifier, current Unix time and positive
maximum age in seconds. For example, a host with those inputs can call it as follows.

```python
from scripts.verification.environment.suitability import assess

advice = assess(requirements, inventory_bytes, authenticate=verify_inventory,
                now=now_seconds, max_age=allowed_age_seconds)
```

The verifier must authenticate **these exact bytes** and the issuer's current
authority to report for this project, runner, trust domain and inventory purpose.
It must return literal `True`. Use independent provenance and revocation checks.
A worker assertion, a flag in JSON or a digest supplied with the report cannot
establish this. The module supplies no credentials, verifier or live inventory.

The requirements dictionary has exactly `kind`, `project`, `runner`, `trust_domain`,
`target`, `runner_image_sha256`, `policy_sha256`, `tools` and `inputs`.
The policy must bind the approved recipe, effective flags and path constraints.
Each tool pin has `version` and `sha256`. Input pins map public names to digest
strings. See `test_suitability.py` for synthetic examples.

| Kind | Tools | Required inputs |
| --- | --- | --- |
| `receipt-harness` | `git`, `printf`, `cc`, `rustc`, `cargo` | `original_lock`, `reduced_lock`, `manifest`, `harness`, `sources`, `offline_index` and 36 distinct `archive:<name>-<version>` pins |
| `rust` | `rustc`, `cargo`, `cc` | `manifest`, `lock` and every distinct `archive:<id>` |
| `npm` | `node`, `npm` | `manifest`, `lock` and every distinct `archive:<id>` |

Use lowercase SHA-256 hex except for npm archive SHA-512 hex. Use the exact
tool versions, including two-part GNU `printf` versions such as `9.7`.
T219 requires `x86_64-unknown-linux-gnu`. The host must derive the complete
input set independently and check the source and offline index snapshots.

Inventory is a UTF-8 JSON object of at most 1 MiB, with those same fields
plus integer `observed_at` and `expires_at`. A tool or input pin may be
explicitly `null` for measured absence. Require `observed_at <= now < expires_at`
and `now - observed_at <= max_age`.

- `unknown` covers absent or unauthenticated inventory, incomplete fields,
  different scope, stale or future observations and invalid requests.
- `unsuitable` identifies a measured absence or mismatch in fresh authorized
  inventory. For example, `cargo: null` gives `missing_tool`.
- `suitable` means the supplied facts match. Recheck the actual environment
  and all T219 prerequisites on arrival. No status selects an alternative,
  dispatches work, grants authority or proves a test passed.

## Handoff to T219

The receipt harness at `b317869ec3d81dad57004b85a8ce837cff6ca642` remains
independent. Its original app lock blob `c0c13c10252d5fa5a394a54ad0dfa26075ac9331`
and Studio main's `ff5bf64ff8acae75d7ca167daeb8c24dbf7bd85c` have the same 484
registry records but different file hashes. Do not substitute the checkout lock.
Pairing the harness manifest with the unreduced app lock blocks on the local root.

For a separate harness inventory use `rust --workspace DIR` against an approved
standalone manifest and the **reduced** lock after T219's pin check. Pin the
new workspace and hashes independently. Verify the exact reduced set. T219's
count and membership checks alone cannot identify that set. Preflight requires
`receipt_harness` version `0.0.0` with all 36 recorded archives even though
T219's Linux reference needed only 23. Pin the harness revision, offline
index, effective settings including `CARGO_INCREMENTAL=0` and
`CARGO_PROFILE_TEST_DEBUG=0`, and exact selection in the host policy.
The literal flags are
`["--lib","--no-run","--frozen","-j","2","--message-format=json-render-diagnostics"]`.
Keep T219's Git object checks,
offline index, GNU tools, target, executable scratch, fresh compile and single
test execution intact. This tool does not seed Cargo or npm, change T219, grant
approval or establish build, test or publication readiness.

## Isolated measurements

On the cloud Linux worker with Python 3.12.14, each of five pairs used
opaque objects and tiny stand-in tool files in `/dev/shm`. Cold starts
a new batch. Warm repeats the exact request or switches to a fresh authorized
scratch directory. Two single failure probes followed the final pair.

| Fixture | Cold median | Warm median | Corrupt, blocked | Missing, blocked |
| --- | ---: | ---: | ---: | ---: |
| Rust, same path | 4.840 ms | 2.467 ms | 4.860 ms | 3.592 ms |
| npm, same path | 6.339 ms | 1.330 ms | 5.481 ms | 2.412 ms |
| Rust, fresh sibling | 17.227 ms | 6.752 ms | 10.249 ms | 13.575 ms |

Same-path requests used two 1 MiB objects, including a duplicate npm reference.
Fresh siblings used 36 × 128 KiB (4,718,592 bytes) with identical dependency
keys and distinct execution keys. Every warm request reused all bytes and
rehashed zero archive bytes. A corrupt object after a warm hit and a snapshot
with just 23 of 36 archives both yielded empty pools. Timings cover only
`Batch.prepare`, including profile and tool checks. Real tool hashing costs,
build times, network savings and cross-worker persistence are unmeasured.
