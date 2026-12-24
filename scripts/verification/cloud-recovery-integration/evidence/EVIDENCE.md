# Combined cloud recovery run: NOT PASSED

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `d012d33f712cb0df0b92984cb7ac743c065e7938` (branch tip on origin was `f2c8ab2438c20d1824decb6c3193310529831cba`)
- T499: `77d268a55a93016e822158dd422b598a63a84069` (branch tip on origin was `6bd5e8c236109b66b561357369670c618b7ec2b2`)
- T500: `f72bae3ff8843afa5b8e6c332872df98ba86b22c` (branch tip on origin was `436712fb4086adf0e30f32ae64396f2ac544053a`)
- T501: `e77f0b279dcf63c98d0c57780ff6d77e698c1180` (branch tip on origin was `a951dd377ba214528467d6df20f4ba26ea3527a4`)
- Combined tree: `not built` (merge commit `none`, fixed identity and date)
- Overlay on that tree: not applied
- Harness commit `bc112ad3fb5c3abb07c17535ac05a931b66ebf85`; file hashes (sha256):
  - `run.py` `61bf6be90adaa75dd185cb0bd5fdb58de2eb439f3c3de14727f28480d8754d98`
  - `pins.json` `316e71b9f89289d6b8448fc35319b7a313216c771e914111b149452913c7b92c`
  - `overlay/cloud_recovery_combined_tests.rs` `4a27b51143ee2a8f5afc52fc611065b0a3b466f0feb8fb6bdf56f2850f635f7b`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9
- Missing tools: none

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 | 0 s | git only |
| Pins and paths | **FAIL**: T498: the branch is now at f2c8ab2438c20d1824decb6c3193310529831cba, not the pinned commit; T499: the branch is now at 6bd5e8c236109b66b561357369670c618b7ec2b2, not the pinned commit; T500: the branch is now at 436712fb4086adf0e30f32ae64396f2ac544053a, not the pinned commit; T501: the branch is now at a951dd377ba214528467d6df20f4ba26ea3527a4, not the pinned commit | 2 s | git only |

**10 planned steps did not run** because an earlier step failed. They are not passes.
