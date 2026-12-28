# UI131 combined candidate (T769)

Two patches with the same corrections. Integration testing only, not an independent review. Nothing was merged, and no source
branch was changed.

| | `combined.patch` | `t789-increment.patch` |
|---|---|---|
| What it is | T616–T620 and T622 with their corrections, on T623, T624, T625 and T629 | Only the review corrections, for T789's candidate |
| Applies to | `main` at `afa015e47d5ddbfa2a7ae506106873cc41c8487a` | T789's tree `20d9d8aded759324139d2f22e07461059c51f025` |
| SHA-256 | `a4def3eca3a09e8882cd8c6bc9e938831b7b68cf1b3f76bbfe38727ed4fe81ea` | `95d52fc43bc46cac7b193e21b3d2b396524e32ab80cdfc6ff92180e35b3ceaf1` |
| Tree after applying | `34d93d7861d421f38b43d2af8229d1b97e53236c` | `71b730160d36f22a4d0dbc8d5c8253baf466885f` |
| Full proof | pass | pass |

**With T765's newer increment for T789, use `t789-t765-increment.patch` instead of `t789-increment.patch`: see [T789-T765.md](T789-T765.md).**

**Without it, use T789's candidate with `t789-increment.patch`.** It has T789's five newer increments, including T780's appearance
saves, which `combined.patch` lacks. Exact inputs are in `inputs.txt`.

## Apply it

In a clean checkout. A cloud checkout may fetch `main` only, and then a plain `git fetch origin BRANCH` creates no `origin/BRANCH`.
The full form below works in any checkout. It was tried in a fresh `--single-branch` clone, where the earlier form failed.

```bash
BASE=afa015e47d5ddbfa2a7ae506106873cc41c8487a
BRANCH=claude/council-t769-ui-131-combined-six-section-integration
git fetch origin "+refs/heads/main:refs/remotes/origin/main" "+refs/heads/$BRANCH:refs/remotes/origin/$BRANCH"
git show "origin/$BRANCH:.council/ui131-integration/combined.patch" > /tmp/combined.patch
git show "origin/$BRANCH:.council/ui131-integration/t789-increment.patch" > /tmp/t789-increment.patch
sha256sum /tmp/combined.patch /tmp/t789-increment.patch     # as above
```

T789's candidate with the corrections:

```bash
T789=claude/council-t789-ui131-verify-combined-appearance-saves-a
git fetch origin "+refs/heads/$T789:refs/remotes/origin/$T789"
git show 99391500fe5240b58906e79169aa02cbc7c3c755:.council/ui131-integration-2/combined.patch > /tmp/combined2.patch
git switch --detach "$BASE"
git apply --index /tmp/combined2.patch && git write-tree         # 20d9d8ad…
git apply --index /tmp/t789-increment.patch && git write-tree    # 71b73016…
```

Or this task's own candidate:

```bash
git switch --detach "$BASE"
git apply --index /tmp/combined.patch && git write-tree          # 34d93d78…
```

Then, for either:

```bash
git commit -m "UI131 combined candidate"     # the proof needs a commit
python3 scripts/proof.py --setup && python3 scripts/proof.py
```

The commit hash differs each time; the tree is what identifies the result.

## Review corrections

The review of `611d6c57` had four findings. Each was first tested on T789's candidate as it is:

| Finding | On T789 | Correction |
|---|---|---|
| Ctrl+K discards an unfinished Studio note | **Still happens** | The quick switcher asks "Discard the unfinished note?" before it leaves, as closing Studio does. Cancel returns to the note. Artifacts open beside the view, so they don't ask |
| Escape in worker updates closes Seats first | Fixed by T763 | None in the increment, only a test for the order: updates, Seats, Focus. `combined.patch` takes T763's own increment |
| Open decisions aren't refreshed after a Remote reconnect | **Still happens**: no request in the minute after it | See below |
| Fetch instructions fail in a cloud checkout | T789's README has the same form | Corrected above. T789's branch was not changed |

**Decisions after a lost connection.** Council Remote asks for the open decisions again, and up to four more times if that fails. Until it
has the answer, decision cards and Studio notes on a sign-off can be read but not used, and say why. Unsent text stays. Decisions
closed meanwhile disappear from open chats, without reading the chat history again. An answer requested before the gap is ignored. On T789 this starts
when the connection drops, like T765's worker status; in `combined.patch` it starts at the reconnect.
If all five requests fail, the cards stay held until the next decision event, reconnect or reload.
A question first asked during the gap shows in the inbox at once, but in an already open chat only when that chat next refreshes, as before.

New tests: `src/lib/ui131/decisions.remote.test.ts` and four in `integration.mounted.test.ts`. On T789 without the increment
the Studio and decision tests fail and the Escape one passes. The Escape one fails on this task's earlier candidate. One existing test changed:
"asks again after the network fails the request" in `reconnect.remote.test.ts` failed only the worker request. Now every
request fails while the network is down, because decisions are requested too. Its expectations are the same.

## How it was combined

Every correction passed `git apply --check --index` on its exact source. The corrected trees were then merged in the order
T623, T624, T625, T629, T616, T617, T618, T619, T620, T622. `.council/visuals` (all screenshots) was left out.

Conflicts, and what was kept:

- **`ui131/preferences`, its tests and document (T617 and T623).** T617 was built on an older T623 that saved by sending all
  settings. Kept: T623's later store, which refuses that, plus T617's accents. **Appearance changes can't be saved, see blocker 1.**
- **`settings.rs` (T617 and T629).** T629's later number limits, plus T617's look for new installs.
- **`App.svelte` (T616 and T617).** The shell, plus `applyCurrentAppearance`.
- **`ChatIndex.svelte` (T616 and T618).** T616's Escape layer, plus T618's notice search and separate limits.
- **`VisualThumb.svelte` (T616 and T622).** T616's Escape layer and focus return, plus T622's `onopen`, label and video handling.

Changed because the sections didn't work together, although the text merged:

- **Escape.** T618's own key handler closed the chat index while T616's rail covered it (T616's test failed). It also closed
  Seats or More without telling the shell, so the same key press also left Focus. Seats, More and the issue picker
  now register with `layers.ts`. T618's exceptions stay: Escape in a seat's account list, and while composing text.
- **Theme and Aa buttons.** They focused controls that T617 removed. They now focus Theme mode and Reading font.
- **Appearance editor.** It says that saving isn't possible yet, and no longer says that colors save immediately.

New tests: `src/lib/ui131/integration.mounted.test.ts`, and one in `Appearance.mounted.test.ts` that no appearance control
calls `settings_set`. T617's and T764's tests of saving run against a stand-in for the missing command (`testPatch.ts`, tests only).

## Results

Each proof ran once, in a checkout made by applying the patches to `main`, and passed. The commits are local to the container.

### T789's candidate with `t789-increment.patch`

**Council proof: PASS**

Commit `cd7178b1dc15745b3a687f40352ad9fb6dc29100`, tree `71b730160d36f22a4d0dbc8d5c8253baf466885f`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 847 tests passed, 0 skipped | 49 s |
| Front-end types | pass: no type errors | 12 s |
| Script tests | pass: 103 tests passed, 0 skipped | 43 s |
| Whole app build | pass: app and front end built | 46 s |
| Rust, coordinator and worker, and device tests | pass: 1218 tests passed, 14 skipped | 344 s |
| Orchestration without the desktop | pass: 1211 tests passed, 11 skipped | 265 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

### `combined.patch`

**Council proof: PASS**

Commit `1b8d5712667d200db206a01da66b6eef7bc12b40`, tree `34d93d7861d421f38b43d2af8229d1b97e53236c`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 820 tests passed, 0 skipped | 48 s |
| Front-end types | pass: no type errors | 14 s |
| Script tests | pass: 103 tests passed, 0 skipped | 44 s |
| Whole app build | pass: app and front end built | 322 s |
| Rust, coordinator and worker, and device tests | pass: 1203 tests passed, 14 skipped | 363 s |
| Orchestration without the desktop | pass: 1196 tests passed, 11 skipped | 298 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 10 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

These cover the two candidates. A proof of this branch itself covers only `main` and these files, so its tree differs.

Also run, outside the proof:

- `scripts/search-jump/check.py` in Chromium: 40 of 40 jumps passed on T789 with the increment, 24 of 24 on `combined.patch`.

And on the earlier candidate, tree `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1`, not repeated:

- Command, Focus, Studio, Operations, Review and Appearance in Chromium, at 1440 px in both themes and 390 px in Linen Cream:
  no page errors, and the page never overflowed the window. This used the browser preview's synthetic data.
- With T618's original `ProjectTimeline.svelte` put back, four Escape tests fail. They pass with the change above.

### Intermittent orchestration failure

The review's proof failed once in "Orchestration without the desktop", at `src-tauri/src/projects/autopilot_failure_tests.rs:746`, in
`a_worker_that_is_about_to_go_on_gets_no_second_message`. It passed on its own, and passed in both proofs above.

- These corrections change no Rust.
- `docs/reconnect-race.md` on `claude/council-t614-ui-131-08-production-performance-and-reg` reports it as a race that is also in `main`:
  39 failures in 400 runs under load, and one in a full proof of unchanged `main`. Those counts are its own and were not repeated here.
- That document has a fix, meant for its own pull request. It isn't included here, and no test was skipped or changed for it.
  **Until it lands, a proof of any candidate can fail at that line.**

## Blockers and gaps

1. **Blocker in `combined.patch` only; T780, in T789's candidate, closes it.** Theme, accent, font, text size and zoom can't be saved. On `main` theme, font, text size and zoom can. The backend needs
   `preferences_patch`, described in `docs/ui131-preferences.md`. Without it the only way is to send all settings, which can
   undo a newer approval setting. That is a backend change, outside this task. When it exists, set `patch` on
   `appearancePort` in `src/lib/state.svelte.ts`. New installs do start with Linen Cream and Lexend Open.
2. In `combined.patch` the other Settings sections still save all settings at once, as on `main`. The same document covers this.
3. T624's `continuity/index.ts` is included but not connected; the shell and chat keep their own way back. Its fixes to
   reading positions do work.
4. T621 (Timeline) isn't an input, so Timeline shows T616's plain list. The shell's Map tab also shows T616's list; T619's
   map is under Operations.
5. In a low window the Appearance editor's sticky footer covers one slider row until you scroll. T617 has the same footer
   rule; the shell's header makes it more likely. Not changed: it is a design matter.
6. In the browser preview Review says "unavailable", because the preview has no `threads_list`. T620 alone does the same. No
   mock data was added. Its mounted tests pass.
7. T789's own gaps, listed in its README, still apply to its candidate.
8. Not tested: real accounts, real workers, Council Remote on a phone, real video decoding in WebKitGTK. The combined look still
   needs the user's sign-off.
