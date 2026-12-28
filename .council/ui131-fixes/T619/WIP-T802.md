# WIP: F2 correction for T802, paused

Paused by the owner before any fix was written. Only the failing tests exist. **Don't integrate `wip-t802-tests.patch`:** its
tests fail until the fix is made. The delivered patches and `README.md` in this folder are unchanged since
`183ba3b58b2acd9582445dca88f5dc7a75cf5b70` and don't cover this.

| | |
|---|---|
| Base tree | `06e9b7fa9abbb9de7bb1ef4a7b00ce8688c4096d` |
| Built from | `afa015e47d5ddbfa2a7ae506106873cc41c8487a` plus `.council/ui131-integration-2/combined-3.patch` at `111c9ea98c0d588c65b940ca75809d70459c0d81` |
| `wip-t802-tests.patch` SHA-256 | `55c644e5415bd7bc89afa6df0d1c3f1d0bd32ea10d91afa4c863f52b4e3d828f` |

It adds 17 mounted tests to `src/lib/workers/reconnect.remote.test.ts`. On the base tree 14 of them fail and 3 pass; the
38 tests that were there before still pass.

## Causes found, all in `src/lib/projects.svelte.ts` unless named

- `load()` waits for `projects_list` and then always sends its own `workers_list`, even when a reconnect has asked since.
- `confirming()` returns any request newer than the gap that is still open, including one that a newer list already
  replaced. An opening Monitor then waits for it. It also blocks retries, and from the code also the decision refresh.
- `workers/Workspace.svelte` starts as waiting even when the store already has a current list. Activity shares that view,
  so both go Unknown.

## Planned fix, not written or tested

- `load()` notes the last worker request when it starts. Afterwards it uses a later request that is open or answered,
  and leaves the workers to the reconnect while the stream is down.
- `confirming()` considers only the newest request, and only while the workers are stale. Monitor may share the newest open one.
- Showing a list releases everyone still waiting for an older request, and cancels a retry that is due.
- Monitor starts as waiting only when the store has no current list.

## Still to do

1. Write the fix on the base tree above, keeping F1 and the decision refresh (`src/lib/ui131/decisions.remote.test.ts`).
2. Make the minimal increment against that tree, and update `fix.patch`, the proof bundle and `README.md`.
3. Run the full proof separately for the submitted commit and for the applied tree, and report intermittent failures.
