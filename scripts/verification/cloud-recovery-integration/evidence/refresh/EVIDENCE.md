# Combined cloud recovery run, pin set `refresh`: every step passed

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.
It reports what this harness ran. It is not a review verdict on any branch.

> Pins given by the coordinator after T500 was corrected. T498, T499 and T501 have the same trees as their original pins; only T500's sources differ.

> The coordinator reports known review failures in this T501 revision: duplicate notes on restart, replacement on an ambiguous local failure, and obsolete reminders. This harness does not reproduce or cover them, so a run in which every step passes is not an overall success of the combined change.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `f2c8ab2438c20d1824decb6c3193310529831cba` (branch tip on origin matched)
- T499: `6bd5e8c236109b66b561357369670c618b7ec2b2` (branch tip on origin matched)
- T500: `436712fb4086adf0e30f32ae64396f2ac544053a` (**the branch on origin had moved on to `68c16d12ddbf529ec0bc8318bd26db17f443eb28`, which this run did not test**)
- T501: `a951dd377ba214528467d6df20f4ba26ea3527a4` (**the branch on origin had moved on to `aa45e529b0287f0227041b8c61df351b367747d9`, which this run did not test**)
- Combined tree: `efa178db7da70fd1173eb9b73ce86e30a58e5ad8` (merge commit `d6ffb8b075d2b742d118141e8b10660ff868743f`, fixed identity and date)
- Overlay on that tree: `?? src-tauri/src/projects/cloud_recovery_combined_tests.rs`, `?? src-tauri/tests/fakes/fake_codex_cloud_recovery.sh`, `M src-tauri/src/projects/autopilot_failure_tests.rs`
- Harness commit `41bb995f066fcc09ea3419f71efa0e54faaed74c`; file hashes (sha256):
  - `run.py` `23b91ff7aa01404a757542239722d56fbb882d8bbd33e3945c9c44315dcad145`
  - `pins/refresh.json` `0b91e9e3f9338c8ebf2efdd8b26fb8884f12dbe9b62961587ee5461e35951eae`
  - `overlay/cloud_recovery_combined_tests.rs` `4a27b51143ee2a8f5afc52fc611065b0a3b466f0feb8fb6bdf56f2850f635f7b`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9
- Missing tools: none
- Cargo target folder: reused from an earlier build in this container, so compile times are not from scratch

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 | 0 s | git only |
| Pins and paths | pass: 4 pins on base c45a010dda23, 15 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T500, T501 | 1 s | git only |
| Combined tree | pass: tree efa178db7da70fd1173eb9b73ce86e30a58e5ad8; each changed path equals its branch | 1 s | git only |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed | 0 s | git only |
| Front end for embedding | pass: front end built for embedding | 7 s | `npm ci`<br>`npx vite build` |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) | 79 s | `cargo test --locked --no-run` |
| Combined regression tests (this harness) | pass: 5 tests passed, 0 failed, 0 ignored | 8 s | `cargo test --locked --lib -- t503_ --test-threads=1` |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored | 2 s | `cargo test --locked --lib -- projects::worker::disconnect:: store::projects::tests::cloud_ --skip t503_` |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::recovery:: --skip t503_` |
| T500's own tests in the combined tree | pass: 25 tests passed, 0 failed, 0 ignored | 5 s | `cargo test --locked --lib -- orchestration::dispatch:: projects::tests::cloud_autopilot_tests:: --skip t503_` |
| T501's own tests in the combined tree | pass: 37 tests passed, 0 failed, 0 ignored | 15 s | `cargo test --locked --lib -- projects::autopilot::tests:: projects::autopilot_failure_tests:: --skip t503_` |
| Whole lib suite of the combined tree | pass: 926 tests passed, 0 failed, 13 ignored | 70 s | `cargo test --locked --lib -- --skip t503_` |
