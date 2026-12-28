# T619: worker holds and Remote reconnects

> Checkpoint: `fix.patch` was revised after review. The numbers below still describe the earlier patch; the new proof is running.

`fix.patch` fixes T699 findings F1 and F2 on the T619 branch. Behavior only: no styles, layout or pictures change.

| | |
|---|---|
| Base commit | `0656ed9f7a294652daf8436c60940b660a0f00f6` (tree `bc4d8f67f242e8442ea5ff4b11d9bddf9e5fe74d`) |
| `fix.patch` SHA-256 | `74e8cd13e87b91940aa2fa2a1deb512489a5b7595b093ce99e62013ecf028630` |
| Tested tree (base + patch) | `62c60caad30f2b89875c9f2db33d8554a5604970` |

To apply and confirm, on a clean checkout of the base:

```bash
git apply --check fix.patch && git apply --index fix.patch
git write-tree   # 62c60caad30f2b89875c9f2db33d8554a5604970
```

`git apply --check` passed on a clean checkout of the base, and the result is the tested tree.

## What changed

**F1, `workers/work.ts` and `workers/WorkerQueue.svelte`**
- A `launch_unknown` task stays "On hold · Launch unconfirmed" until a dashboard reports another queue phase for
  it. The hold list can no longer clear it, whether missing, partial or complete. Nor can a newer worker record.
- An `uncertain` launch that the hold list doesn't name shows "Unknown · Delivery unconfirmed". Before, it showed
  "Queued · Waiting for dispatch". The opened row no longer says "Ready to start" either. It counts under
  Unknown, and under On hold only when the hold list names it.

**F2, `projects.svelte.ts`, `WorkersPane.svelte`, `workers/Workspace.svelte` and `api.svelte.ts`**
- A reconnect requests the worker list once. The pane and an open Monitor share that request.
- Rows stay Unknown until a list requested after the reconnect arrives. An answer requested earlier doesn't count.
- A failed request is asked again after 1, 3, 10 and 30 seconds at most, and stops at the first answer. After that
  the next reconnect, worker event or restored request recovers it. Nothing runs on a schedule.
- If one request fails while the event stream stays open, the pane asks for the list once requests work again.
  No reconnect event follows such a failure.

## Tests

Two new files, 24 mounted tests. No existing test was changed.

- `workers/launchHolds.mounted.test.ts` (13): the workspace with each kind of hold list, On hold and Unknown counts,
  stopped tasks, and the Activity pane.
- `workers/reconnect.remote.test.ts` (11): the Remote build with the real store. Drops and answers come only through
  a stand-in `EventSource` and `fetch`. No test assigns `projects.workers`.

| Run | Before (base) | After (patched) |
|---|---|---|
| The 24 new tests | 21 failed, 3 passed | 24 passed |
| All of `src/lib/workers` | 22 passed (without the new tests) | 46 passed |

The 3 that already passed on the base cover behavior that was right: a missing list, a partial list, and the pane and
Monitor together.

As an extra check, `src/lib/ui131` from T615 at `58833deec3c1fb12bffdf53b59cfe93ef0ac014e` was laid over the patched
tree, because `work.ts` switches to that module once it exists. All 46 tests passed there too.

## Proof

`python3 scripts/proof.py` in one Claude cloud container, first run of this commit, exit 0:

**Council proof: PASS**, tree `62c60caad30f2b89875c9f2db33d8554a5604970`, on top of `origin/main`
`afa015e47d5ddbfa2a7ae506106873cc41c8487a`. The commit, `9f8466ff9bc3459d0e1bd1becc9d8d6c12a6ba1b`, was local to the
container and wasn't pushed. Compare the tree.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 536 tests passed, 0 skipped | 23 s |
| Front-end types | pass: no type errors | 10 s |
| Script tests | pass: 103 tests passed, 0 skipped | 43 s |
| Whole app build | pass: app and front end built | 282 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 284 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 234 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 6 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 40 s |

Ubuntu 24.04.5 LTS, rustc 1.100.1, node v22.24.0, WebKitGTK 2.52.6.

## Not covered

- F3, F4 and F5 are unchanged, except that a failed worker list after a reconnect now retries by itself.
- No physical phone, real Remote connection or real accounts were used.
- The integrated app needs its own proof and still needs the existing visual approvals.
