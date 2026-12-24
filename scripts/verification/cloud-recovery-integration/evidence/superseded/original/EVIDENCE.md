# Combined cloud recovery run, pin set `original`: every step passed

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.
It reports what this harness ran. It is not a review verdict on any branch.

> The pins this task was assigned first. All four branches have since moved; see the refresh set.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `d012d33f712cb0df0b92984cb7ac743c065e7938` (**the branch on origin had moved on to `f2c8ab2438c20d1824decb6c3193310529831cba`, which this run did not test**)
- T499: `77d268a55a93016e822158dd422b598a63a84069` (**the branch on origin had moved on to `6bd5e8c236109b66b561357369670c618b7ec2b2`, which this run did not test**)
- T500: `f72bae3ff8843afa5b8e6c332872df98ba86b22c` (**the branch on origin had moved on to `68c16d12ddbf529ec0bc8318bd26db17f443eb28`, which this run did not test**)
- T501: `e77f0b279dcf63c98d0c57780ff6d77e698c1180` (**the branch on origin had moved on to `aa45e529b0287f0227041b8c61df351b367747d9`, which this run did not test**)
- Combined tree: `eec25cf4e7cfcb2f795c3f8d3655e61e6b485f06` (merge commit `7d418cb821b56f7592000e8da319a7a10c61b583`, fixed identity and date)
- Overlay on that tree: `?? src-tauri/src/projects/cloud_recovery_combined_tests.rs`, `?? src-tauri/tests/fakes/fake_codex_cloud_recovery.sh`, `M src-tauri/src/projects/autopilot_failure_tests.rs`
- Harness commit `41bb995f066fcc09ea3419f71efa0e54faaed74c`; file hashes (sha256):
  - `run.py` `23b91ff7aa01404a757542239722d56fbb882d8bbd33e3945c9c44315dcad145`
  - `pins/original.json` `7eb98d5739e7c4ed86712b213078a06953a5945ac91c78d983d34d6267dbbbb1`
  - `overlay/cloud_recovery_combined_tests.rs` `4a27b51143ee2a8f5afc52fc611065b0a3b466f0feb8fb6bdf56f2850f635f7b`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9
- Missing tools: none
- Cargo target folder: reused from an earlier build in this container, so compile times are not from scratch

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 | 0 s | git only |
| Pins and paths | pass: 4 pins on base c45a010dda23, 14 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498, T499, T500, T501 | 1 s | git only |
| Combined tree | pass: tree eec25cf4e7cfcb2f795c3f8d3655e61e6b485f06; each changed path equals its branch | 1 s | git only |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed | 0 s | git only |
| Front end for embedding | pass: front end built for embedding | 7 s | `npm ci`<br>`npx vite build` |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) | 87 s | `cargo test --locked --no-run` |
| Combined regression tests (this harness) | pass: 5 tests passed, 0 failed, 0 ignored | 8 s | `cargo test --locked --lib -- t503_ --test-threads=1` |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored | 2 s | `cargo test --locked --lib -- projects::worker::disconnect:: store::projects::tests::cloud_ --skip t503_` |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::recovery:: --skip t503_` |
| T500's own tests in the combined tree | pass: 9 tests passed, 0 failed, 0 ignored | 1 s | `cargo test --locked --lib -- orchestration::dispatch:: --skip t503_` |
| T501's own tests in the combined tree | pass: 37 tests passed, 0 failed, 0 ignored | 16 s | `cargo test --locked --lib -- projects::autopilot::tests:: projects::autopilot_failure_tests:: --skip t503_` |
| Whole lib suite of the combined tree | pass: 925 tests passed, 0 failed, 13 ignored | 68 s | `cargo test --locked --lib -- --skip t503_` |
