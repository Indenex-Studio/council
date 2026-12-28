# Offline Rust regressions

Run from the Council root on Linux with Python 3.11+, a cached Rust toolchain
and the crates in the [eligibility-review lockfile](../eligibility-review/Cargo.lock).
Bundled SQLite needs `cc` and `ar`. The runner uses GNU `timeout` and a
writable scratch directory that allows executables.

## Reproduce the six reviewed suites

The tests live on separate branches. With the base and six commits already
in the local Git object store, run the following commands. This mode requires
Git with `--no-lazy-fetch` support.

```sh
export TMPDIR=/run/media/system/NVME2TB/WAR/council-test
python3 -IB scripts/verification/regressions/run.py --from-pins
```

Expect 11 top-level regressions. Each pin must add exactly the listed regular
file relative to `0e74c4c0c7287741630ca1b7b5e24acfdaf5ff79`. The runner reads
only those blobs into temporary storage and tests the **current checkout's**
optimization modules. It never fetches, checks out a branch or writes into
the source tree.

| Task | File | Commit | Tests |
| --- | --- | --- | ---: |
| T350 | `cloud_review_2.rs` | `bb87ce59476b` | 1 |
| T354 | `impact_8.rs` | `a94ccafef00d` | 1 |
| T355 | `impact_2.rs` | `dbbe2d50de32` | 2 |
| T357 | `impact_3.rs` | `d4327862158b` | 1 |
| T359 | `impact_5.rs` | `4b5632bc6396` | 4 |
| T360 | `impact_6.rs` | `a8694850ced9` | 2 |

If the local checkout lacks these objects, fetch them from Council's origin
while connected, before running the offline checks.

```sh
git fetch --no-tags --no-recurse-submodules origin \
  bb87ce59476be775a6ddbf643e16c337b791c9ad \
  a94ccafef00d3eb2d2bb7308c95ed781059d6837 \
  dbbe2d50de320f2986beb1790d6a59544782ee72 \
  d4327862158bfb9ce0d96c4166c3510b26dc6af2 \
  4b5632bc6396c149e8291de69500aa604f411e6f \
  a8694850ced941c68b2ad2be2257c093ea4d396b
```

## Run local files

Once the reviewed files are present in this directory, omit `--from-pins` to
run all local `*.rs` files. Review new inputs before running them. Use regular
files named with lowercase ASCII letters, digits and underscores, starting
with a letter. Missing reviewed files cause an error even if other files exist.

```sh
python3 -IB scripts/verification/regressions/run.py
```

Both modes copy the standalone eligibility-review package into scratch space
and add a separate `[[test]]` target per source. The shared build runs
`cargo test --locked --offline -j1 --test '*' --no-run` with a five-minute
limit. The runner executes each binary serially with one test thread and a
30-second limit. It skips names containing `::` so unit tests imported from
the optimization modules cannot count as regressions. Keep new cases at the
file's top level. Every target must pass at least one test and each test in
`EXPECTED` must pass in its own target. Failures stop the run.

## Check the runner without Rust

Add `--plan` to either mode to generate the scratch package and list targets.
The Python tests use synthetic inputs and simulated Cargo and libtest output.
They also work without the pinned commits. Neither check runs Rust tests.

```sh
python3 -IB scripts/verification/regressions/run.py --from-pins --plan
python3 -IB -m unittest discover -s scripts/verification/regressions -p 'test_*.py' -v
```
