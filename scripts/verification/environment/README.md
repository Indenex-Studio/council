# Offline test environment preflight

This standalone Linux tool inventories Rust or npm lockfiles. For a trusted
runner it can also supply **verified registry archive bytes** to adjacent
requests in one Python process. It never installs, extracts, builds, launches
tools, fetches, edits caches or emits a test result.

## Run from the Council root

Use Python 3.11+ with its standard library. These commands need only writable
RAM in `/dev/shm`. Both create and remove private temporary directories.

```sh
timeout 20s python3 -EsB scripts/verification/environment/test_preflight.py -v
timeout 20s python3 -EsB scripts/verification/environment/benchmark.py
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

The JSON object has exactly the following fields. See `benchmark.fixture` for a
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
measure its image or validate the version label independently. The fingerprint is SHA-256
over the versioned domain and canonical profile JSON, including every field.
Object key order is immaterial and flag order matters.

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

Limits are 16 requests per CLI, 64 KiB per profile, 2 MiB per manifest or lock,
256 MiB per tool, 2,048 dependency records, 32 MiB per archive and 256 MiB of
unique archive payload per request. Old and new payloads can coexist during a
transition. Caller-held references extend their lifetime.

## Handoff to T219

The receipt harness at `b317869ec3d81dad57004b85a8ce837cff6ca642` remains
independent. Its original app lock blob `c0c13c10252d5fa5a394a54ad0dfa26075ac9331`
and Studio main's `ff5bf64ff8acae75d7ca167daeb8c24dbf7bd85c` have the same 484
registry records but different file hashes. Do not substitute the checkout lock.
Pairing the harness manifest with the unreduced app lock blocks on the local root.

For a separate harness inventory use `rust --workspace DIR` against an approved
standalone manifest and the **reduced** lock after T219's pin check. Pin the
new workspace and hashes independently. The conservative inventory needs all
36 recorded archives even though T219's Linux reference needed only 23.
A fresh random scratch path changes the key. Bind its test flags, two jobs
(`-j2`), `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_TEST_DEBUG=0` in the trusted
profile and recipe policy. Keep T219's Git object checks,
offline index, GNU tools, target, executable scratch, fresh compile and single
test execution intact. This tool does not seed Cargo or npm, change T219, grant
approval or establish build, test or publication readiness.

## Isolated measurements

On the cloud Linux worker with Python 3.12.14, five paired runs used two
1 MiB opaque objects and tiny stand-in tool files per ecosystem in `/dev/shm`.
Cold starts a new batch. Warm repeats the exact request. The final pair was
followed by one same-size corruption and one missing-file observation.

| Fixture | Cold median | Warm median | Corrupt, blocked | Missing, blocked |
| --- | ---: | ---: | ---: | ---: |
| Rust | 3.976 ms | 0.786 ms | 1.680 ms | 4.395 ms |
| npm | 8.154 ms | 0.914 ms | 2.693 ms | 5.826 ms |

Each cold request verified 2,097,152 archive bytes. Each warm request reused
all 2,097,152 bytes and rehashed zero archive bytes. npm's three references
required two objects. Both failures returned no inputs. Timings cover only
`Batch.prepare`, including profile and tool checks. Real tool hashing costs,
build times, network savings and cross-worker persistence are unmeasured.
