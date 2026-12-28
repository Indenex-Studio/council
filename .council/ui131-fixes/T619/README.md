# T619: worker holds and Remote reconnects

> Checkpoint: the patches were revised after review. The numbers below still describe the earlier ones; the new proof is running.

`fix.patch` fixes T699 findings F1 and F2 on the T619 branch. Behavior only: no styles, layout or pictures change.

| | |
|---|---|
| Base commit | `0656ed9f7a294652daf8436c60940b660a0f00f6` (tree `bc4d8f67f242e8442ea5ff4b11d9bddf9e5fe74d`) |
| `fix.patch` SHA-256 | `4b795856aeb158b389dd457bce900ba16c0d7a8f93c2a00af07e5f0b6882fd4d` |
| Tested tree (base + patch) | `74d84d9e53e11ddd3acda9ec8de3166c07737b01` |

To apply and confirm, on a clean checkout of the base:

```bash
git apply --check fix.patch && git apply --index fix.patch
git write-tree   # 74d84d9e53e11ddd3acda9ec8de3166c07737b01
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
- Rows stay Unknown until a list requested after the reconnect arrives.
- A list requested before the drop is discarded, whether it arrives during the drop or after it. It can no longer
  put finished statuses on Unknown rows or remove rows. While the stream is down, no list confirms anything.
- A failed request is ignored once a newer list is shown or a reconnect has replaced it. A late network failure no
  longer marks Remote offline when a later request, or the reopened stream, already got through.
- A failed request is asked again after 1, 3, 10 and 30 seconds at most, and stops at the first answer. After that
  the next reconnect, worker event or restored request recovers it. Nothing runs on a schedule.
- If one request fails while the event stream stays open, the pane asks for the list once requests work again.
  No reconnect event follows such a failure.

## Tests

Two new files, 37 mounted tests. No existing test was changed.

- `workers/launchHolds.mounted.test.ts` (13): the workspace with each kind of hold list, On hold and Unknown counts,
  stopped tasks, and the Activity pane.
- `workers/reconnect.remote.test.ts` (24): the Remote build with the real store. Drops and answers come only through
  a stand-in `EventSource` and `fetch`. No test assigns `projects.workers`.

| Run | Before (base) | After (patched) |
|---|---|---|
| The 37 new tests | 33 failed, 4 passed | 37 passed |
| All of `src/lib/workers` | 22 passed (without the new tests) | 59 passed |

The 4 that already passed on the base cover behavior that was right: a missing list, a partial list, the pane and
Monitor together, and Council's error for a request from before the drop.

The review of `ad42eed81319cc90f08ac7e486acd3a1f44de588` found two races: late answers from before the drop, and late
failures of superseded requests. 13 of the tests cover both, in each order. 10 of them fail on that earlier patch.

As an extra check, `src/lib/ui131` from T615 at `58833deec3c1fb12bffdf53b59cfe93ef0ac014e` was laid over the patched
tree, because `work.ts` switches to that module once it exists. All 59 tests passed there too.

## Proof

`python3 scripts/proof.py` in one Claude cloud container, first run of this commit, exit 0:

**Council proof: PASS**, tree `74d84d9e53e11ddd3acda9ec8de3166c07737b01`, on top of `origin/main`
`afa015e47d5ddbfa2a7ae506106873cc41c8487a`. The commit, `bc0be63ceed25d831daef35c36c40044fd0f948d`, was local to the
container and wasn't pushed. Compare the tree.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 549 tests passed, 0 skipped | 19 s |
| Front-end types | pass: no type errors | 6 s |
| Script tests | pass: 103 tests passed, 0 skipped | 47 s |
| Whole app build | pass: app and front end built | 60 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 234 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 203 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 8 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 40 s |

Ubuntu 24.04.5 LTS, rustc 1.100.1, node v22.24.0, WebKitGTK 2.52.6.

## Increment for the T769 combined tree

`t769-increment.patch` holds only the two race fixes and their 13 tests, for a tree that already has the earlier
`fix.patch`. It touches `api.svelte.ts`, `projects.svelte.ts` and `workers/reconnect.remote.test.ts`, and nothing the
integration added. Don't apply it on top of the current `fix.patch`, which already includes it.

| | |
|---|---|
| Base tree | `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1` |
| Built from | `afa015e47d5ddbfa2a7ae506106873cc41c8487a` plus `combined.patch` at `611d6c5706faac89a7c3e2c241bf7aaaeb67153e` |
| `t769-increment.patch` SHA-256 | `7192040d77dcefea2f0e6c0fbede452225cde6d460061f1a5830b4e55498a5da` |
| Resulting tree | `32c380ee41a4a2b6bc7822db9f3cccb4d79c4098` |

`git apply --check` passed on a second, clean copy of the base tree, and applying it there gave the same result.

| Check on the combined tree | Without the increment | With it |
|---|---|---|
| `workers/reconnect.remote.test.ts` | 10 failed, 14 passed | 24 passed |
| All of `src/lib/workers` | not run | 59 passed |
| All front-end tests | not run | 812 passed |
| Front-end types, front-end build | not run | pass |

The full proof above is for the T619 tree. It was not run on the combined tree.

## Not covered

- F3, F4 and F5 are unchanged, except that a failed worker list after a reconnect now retries by itself.
- No physical phone, real Remote connection or real accounts were used.
- The integrated app needs its own proof and still needs the existing visual approvals.
