# Council worker verification tracker

**Shadow only. Production trust is unavailable.** Existing CI, independent
review, visual sign-off and owner decisions remain authoritative. The
[lifecycle audit](audit.md) covers Studio `Indenex-Studio/council` at
`6100034d5ae56d49ed46d9d32964db4b0dc84d05`. Keep that baseline separate
from the published candidates below. See [architecture](architecture.md)
for component ownership and [decisions](decisions.md) for measurement limits.

## Offline acceptance checklist

Use isolated, disposable RAM fixtures with cached dependencies and the
pinned Git objects. Use Linux, Python 3.11+ and an executable RAM `$TMPDIR`.
Keep `/dev/shm` and any configured fixture paths RAM-backed. A missing
input leaves the check outstanding.
Run each group from its indicated source, never against a live worker.

- [ ] **Recovery and laptop dispatch.** [T234 `3055e620`](https://github.com/Indenex-Studio/council/blob/3055e62015bcd7686d7fac1fcbf95819ca726515/src-tauri/src/projects/tests/dispatch_tests.rs)
  already includes the T229 base, T227/T228 backend and T230 UI. Its tree is
  `c8ce42d206e8f5a384c4fb2a5bd834f85631ee74`. Set `$D` to the absolute
  [T226 `d8241f9b` dispatch-candidate directory](https://github.com/Indenex-Studio/council/blob/d8241f9b1d4e1aa55879348d0fd9af96153973b4/scripts/verification/dispatch-candidate/README.md)
  outside the index. Use Bash in an **empty RAM worktree with a private Git
  index and object store**. Apply the patch once. Exclude the separate
  `9f95917d` cutoff. Stop on any mismatch.

  ```bash
  set -eu
  (cd "$D" && sha256sum -c SHA256SUMS)
  git read-tree 3055e62015bcd7686d7fac1fcbf95819ca726515
  git apply --cached "$D/dispatch.patch"
  test "$(git write-tree)" = c46bd38ab20a608d1c5158728c94c022ec7a9212
  git checkout-index --all
  ```

- [ ] **Combined tree only.** For source checks alone run
  `python3 -B scripts/orchestration-offline.py --check-queue-contracts`.
  The headless generator includes that check. With cached frontend assets,
  require all ten selectors in one run and both mounted suites to pass.
  Check seven silent workers, one recent item and three archived reviews
  without redispatch. Verify the laptop working directory and profile survive
  resume and completion and delivery happen only once across restarts.

  ```bash
  mapfile -t cases < "$D/selectors.txt"
  test "${#cases[@]}" -eq 10
  python3 -B scripts/orchestration-offline.py
  cargo test --offline --manifest-path src-tauri/target/core/Cargo.toml --lib -- "${cases[@]}" --test-threads=1
  ./node_modules/.bin/vitest run src/lib/recovery.mounted.test.ts src/lib/workerCompletion.mounted.test.ts
  ```

- [ ] **Runner records.** At [T217 `1ebf8a45`](https://github.com/Indenex-Studio/council/blob/1ebf8a45d9d6030d57c1700262d967df6f293d5a/scripts/verification/runner-measurements/README.md)
  with cached T214 and T223 sources, run
  `timeout 15s python3 -I -B scripts/verification/runner-measurements/test_exporter.py -v`.
  Require three unsigned records or none. Without an independent issuer,
  environment, toolchain and dependencies stay `unverified`.

- [ ] **Readiness gate.** At [T225 `1ef457e5`](https://github.com/Indenex-Studio/council/blob/1ef457e53618244563b11cb239f9a64f2848966b/src-tauri/src/optimization/eligibility.rs)
  require all 19 standalone tests, including lost acknowledgements and
  cross-scope replay, to pass.

  ```sh
  rustc --edition=2021 -O --test src-tauri/src/optimization/eligibility.rs -o "$TMPDIR/eligibility"
  "$TMPDIR/eligibility" --test-threads=1
  ```

- [ ] **Receipt integration.** At [T219 `5df4139d`](https://github.com/Indenex-Studio/council/blob/5df4139d475f3b2463d95848697873af0e76703a/scripts/verification/receipt-harness/README.md)
  use `--checkpoint` for current T225 eligibility. The default is historical.
  Require `passed` for 25 receipt/review, 4 checkpoint, 8 bridge and 5 SQLite
  Rust cases respectively. Only the last three Rust launchers support
  `--check-only`, which verifies staging. The Python SQLite suite separately
  checks five crash and reopen cases.

  ```sh
  H=scripts/verification/receipt-harness
  python3 -B "$H/run.py" --scratch "$TMPDIR"
  python3 -B "$H/interop.py" --checkpoint --scratch "$TMPDIR"
  python3 -B "$H/bridge.py" --scratch "$TMPDIR"
  python3 -B "$H/sqlite_fixture.py" --scratch "$TMPDIR"
  timeout 20s python3 -B "$H/test_sqlite.py" -v
  ```

- [ ] **Inspection boundary.** From T219, run
  `python3 -I -B scripts/verification/receipt-harness/shadow_handoff.py --scratch "$TMPDIR"`
  separately with the pinned adapter and full **T229** history. Expect
  exit 2, `deferred`, zero authenticated results and `existing_ci_and_review`.
  Exit 1 means inspection failed. CodeQL applicability remains unknown.
  This covers T229 only. It cannot verify T234 or the patched tree.

**T215 verified** both checksums, the exact combined tree, ten distinct
source selectors, queue contracts, checkpoint staging (ten altered inputs
rejected) and five Python SQLite tests. Compiled tests, mounted UI, exporter
and T229 inspection remain unverified here.

## Owner-only rollout and fallback

Only the owner can authorize rollout. [T226 completion](https://github.com/Indenex-Studio/council/blob/d8241f9b1d4e1aa55879348d0fd9af96153973b4/docs/queue-recovery.md)
needs explicit owner action and a verified result for the exact enrolled
attempt. [Local review handoff](https://github.com/Indenex-Studio/council/blob/d8241f9b1d4e1aa55879348d0fd9af96153973b4/docs/review-handoff.md)
needs a separate desktop opt-in for an independent, read-only reviewer at
the exact head. Neither grants a verdict. Disabling heartbeat holds enrolled
work. Leave uncertain sends held for inspection.

No fixture supplies production enrollment, authenticated execution, independent
approval or a durable host registry. T225 needs matching host and journal
checkpoints and a fresh acknowledgement of the next revision. Even
`ShadowReady` grants no authority. On missing trust retain CI and review.
Block on confirmed failure, unavailable CI or uncertain storage. Stop shadow
evaluation on rollback, preserve the journal and redeliver outstanding
failures. Discard only disposable fixtures.

Check this tracker from the T215 root with
`timeout 15s python3 -I -B docs/worker-verification/test_audit.py -v`.
The [tests](test_audit.py) require the linked Git objects and prior T199
examples locally. They do not run the candidate suites.
