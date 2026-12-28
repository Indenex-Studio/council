# T619: worker holds and Remote reconnects

`fix.patch` fixes T699 findings F1 and F2 on the T619 branch. Behavior only: no styles, layout or pictures change.

| | |
|---|---|
| Base commit | `0656ed9f7a294652daf8436c60940b660a0f00f6` (tree `bc4d8f67f242e8442ea5ff4b11d9bddf9e5fe74d`) |
| `fix.patch` SHA-256 | `50e4385184243a770a59bb88ad594b866fd119fac66db6dab6e1feea1ee43b05` |
| Tested tree (base + patch) | `8e6a875913d2c7aeafbcab5a013dd036ce7d395e` |

To apply and confirm, on a clean checkout of the base:

```bash
git apply --check fix.patch && git apply --index fix.patch
git write-tree   # 8e6a875913d2c7aeafbcab5a013dd036ce7d395e
```

`git apply --check` passed on a clean checkout of the base, and the result is the tested tree.

## What changed

**F1, `work.ts`, `workerGraph.ts`, `WorkerQueue.svelte` and `QueueTools.svelte` in `workers/`**
- A `launch_unknown` task stays "On hold · Launch unconfirmed" until a dashboard reports another queue phase for
  it. The hold list can no longer clear it, whether missing, partial or complete. Nor can a newer worker record.
- An `uncertain` launch that the hold list doesn't name shows "Unknown · Delivery unconfirmed". Before, it showed
  "Queued · Waiting for dispatch". The opened row no longer says "Ready to start" either. It counts under
  Unknown, and under On hold only when the hold list names it.
- "Queue details" leaves launches that were handed over (`uncertain`, `launch_unknown`, or a lost worker) out of
  "ready but not started" and "oldest waiting". The backend's summary counts them, because their thread still reads
  as queued. Otherwise the numbers follow the same rule as the backend.
- The Map no longer draws such a launch, or any held task, as waiting for a dependency. The link itself stays.

**F2, `projects.svelte.ts`, `WorkersPane.svelte`, `workers/Workspace.svelte` and `api.svelte.ts`**
- The project store alone asks for the workers after a gap, once. The pane no longer sends requests of its own, and an
  open Monitor shares a request that is already on its way.
- Nothing asks while the stream is down, even if other requests get through. The reopened stream asks. A refresh or
  retry that was already due is covered by that request and doesn't follow it.
- Rows stay Unknown until a list requested after the gap arrives. A list requested before the gap is discarded, and so
  is one answered while the stream is down. The one exception is a page with no list at all yet, which shows its first.
- A failed request while the stream stays open counts as a gap too. The list is asked for once requests work again.
- A failure is ignored once a newer list is shown or a gap has replaced the request. A late network failure doesn't
  mark Remote offline when a later request, or the reopened stream, already got through.
- Any newer list ends the wait in Monitor and Activity, even while an older request is still open.
- A failed request is asked again after 1, 3, 10 and 30 seconds at most, and stops at the first answer. After that
  the next reconnect, worker event or restored request recovers it. Nothing runs on a schedule.

## Tests

Two new files, 56 mounted tests. No existing test was changed.

- `workers/launchHolds.mounted.test.ts` (18): the workspace with each kind of hold list, On hold and Unknown counts,
  stopped tasks, the Activity pane, Queue details and the Map.
- `workers/reconnect.remote.test.ts` (38): the Remote build with the real store. Drops and answers come only through
  a stand-in `EventSource` and `fetch`. No test assigns `projects.workers`.

| Run | Before (base) | After (patched) |
|---|---|---|
| The 56 new tests | 51 failed, 5 passed | 56 passed |
| All of `src/lib/workers` | 22 passed (without the new tests) | 78 passed |

The 5 that already passed on the base cover behavior that was right there.

Tests added for each review:

| Reviewed commit | Findings | New tests | Failing on that commit's patch |
|---|---|---|---|
| `ad42eed81319cc90f08ac7e486acd3a1f44de588` | late answers and late failures around a reconnect | 13 | 10 |
| `bdcc8601b5e4b711452e04c7f41fdca5f6eaab84` | answers during a drop, duplicate requests, stuck Unknown, Queue details | 19 | 17 |

As an extra check, `src/lib/ui131` from T615 at `58833deec3c1fb12bffdf53b59cfe93ef0ac014e` was laid over the patched
tree, because `work.ts` switches to that module once it exists. All 78 tests passed there too.

## Proof

`python3 scripts/proof.py` in one Claude cloud container, first run of this commit, exit 0:

**Council proof: PASS**, tree `8e6a875913d2c7aeafbcab5a013dd036ce7d395e`, on top of `origin/main`
`afa015e47d5ddbfa2a7ae506106873cc41c8487a`. The commit is `57b36c2adab113e3afdaba5d8b1b72bdbc65d6ca`.

That commit is the base plus `fix.patch`, and `proof-commit.bundle` holds it, so a reviewer can run the proof on it.
In a clone that has the base commit:

```bash
git fetch .council/ui131-fixes/T619/proof-commit.bundle t619-fix   # use the bundle's full path
git checkout -B t619-proof FETCH_HEAD && python3 scripts/proof.py
```

Bundle SHA-256: `cc036f3242cf90f389a26144eeccc58d8650e47347202c6ed90fc3db14031ff2`. Fetching it into a fresh clone from GitHub
gave this commit and tree.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 568 tests passed, 0 skipped | 30 s |
| Front-end types | pass: no type errors | 14 s |
| Script tests | pass: 103 tests passed, 0 skipped | 43 s |
| Whole app build | pass: app and front end built | 30 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 265 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 209 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 40 s |

Ubuntu 24.04.5 LTS, rustc 1.100.1, node v22.24.0, WebKitGTK 2.52.6.

This proof covers only that tree. It was not run on either combined tree below.

## Increment for the T789 combined candidate

`t789-increment.patch` holds only the fixes for the review of `bdcc8601` and their 19 tests. Its base already contains
the earlier `fix.patch` and `t769-increment.patch`. Integration-specific work is untouched.

| | |
|---|---|
| Base tree | `20d9d8aded759324139d2f22e07461059c51f025` |
| Built from | `afa015e47d5ddbfa2a7ae506106873cc41c8487a` plus `.council/ui131-integration-2/combined.patch` at `99391500fe5240b58906e79169aa02cbc7c3c755` |
| `t789-increment.patch` SHA-256 | `b2c9f2e303fbb758be9130e9400a1440c34933470168e86de0df6b171f526a76` |
| Resulting tree | `d61097eba27aa40fd4d7823c10a5db1774220d5f` |

`git apply --check` passed on a second, clean copy of the base tree. Applying it there gave the same tree, and
reversing it gave the base again.

| Check on the T789 tree | Without the increment | With it |
|---|---|---|
| The two test files above | 17 failed, 39 passed | 56 passed |
| All of `src/lib/workers` | not run | 78 passed |
| All front-end tests | not run | 858 passed |
| Front-end types, front-end build | not run | pass |

## Earlier increment, already in T789

`t769-increment.patch` is unchanged since `bdcc8601` and kept for reference. It took T769's tree
`51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1` to `32c380ee41a4a2b6bc7822db9f3cccb4d79c4098`, where 812 front-end tests passed. Those results
belong to that tree only. SHA-256: `7192040d77dcefea2f0e6c0fbede452225cde6d460061f1a5830b4e55498a5da`.

## Not covered

- F3, F4 and F5 are unchanged, except that a failed worker list after a gap now retries by itself.
- No physical phone, real Remote connection or real accounts were used.
- The integrated app needs its own proof and still needs the existing visual approvals.
