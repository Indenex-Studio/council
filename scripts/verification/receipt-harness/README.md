# Offline receipt harness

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
