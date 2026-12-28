# T617: the appearance preview stays on screen when settings are saved

`fix.patch` holds the code and its tests, relative to one exact commit. This branch changes no app code itself.

| | |
|---|---|
| Base | `3e847fe08903869a51674a26cb42f4dc7fad70a2` (`codex/council-t617-ui-131-02-linen-cream-driftwood-and-acce`) |
| Patch SHA-256 | `dd7caceb2bb26a6ef2aac751cd6b2e738faa71571ace89645dbee7fb0592934f` |
| Tested tree (base plus patch) | `5d74adfd73296f6423ab380582b04ae46aae5c23` |
| Tested commit | `fa7e25286ab1242e9f72d44e3813aa09f58e8a9f`, local to the cloud container and not pushed. Compare the tree. |

## Apply

In a clean checkout of the base:

```bash
git apply --check fix.patch
git apply --index fix.patch
git write-tree   # 5d74adfd73296f6423ab380582b04ae46aae5c23
```

Checked in fresh clones of the base. `git apply --check` passes and the tree matches.

## The bug (T729 T617-1)

Svelte runs a child's effects before its parent's. A save replaces `app.settings`, so the editor drew its
preview first and App's `$effect(applyCurrentAppearance)` then drew the saved global look over it. With
Driftwood, 17px and Pine selected for a project, and Linen at 22px globally, saving Pine showed Linen at 22px.
Unsaved type changes disappeared from the screen the same way, although the sliders still showed them.

## The change

- `src/lib/state.svelte.ts`: `previewAppearance` records what the editor shows. While Settings is open,
  `applyCurrentAppearance` ends with that preview. It still remembers the saved global theme for the next start.
- `src/views/Appearance.svelte`: the editor calls `previewAppearance`, and clears it on leaving, which restores
  the current view's saved look.
- `docs/ui131-preferences.md`: the integration note describes this.
- `src/App.appearance.mounted.test.ts`: 8 new tests that mount the real `App.svelte`.

`App.svelte`, markup, styles, theme values and existing tests are unchanged.

**For integration:** the preview wins only while `app.view.kind` is `"settings"`, where the editor is mounted
today. If the new shell mounts the editor under another view kind, adjust that condition in
`applyCurrentAppearance`. The new tests find the editor through the `council.settingsTab` storage key and the
General and Appearance buttons inside `.settings`, so a changed Settings navigation may need new selectors.

## Focused tests

The same five test files (`src/App.appearance.mounted.test.ts`, `src/views/Appearance.mounted.test.ts`,
`src/lib/themes.test.ts`, `src/lib/uiPreferences.test.ts`, `src/lib/ui131`) in two fresh clones of the base:

| | Result |
|---|---|
| Before: base plus only the new test file | 5 failed, 48 passed |
| After: base plus the whole patch | 53 passed |

| New test | Before | After |
|---|---|---|
| Saving a project's accent keeps its look; leaving restores each view | fail | pass |
| Saving a project's typography keeps its look | fail | pass |
| An unsaved type draft survives a color save, then discards or saves | fail | pass |
| A global type and zoom draft survives a color save | fail | pass |
| Saving an unrelated setting, or loading settings again, keeps the preview | fail | pass |
| A failed color save keeps the draft | pass | pass |
| Leaving for another section or view drops the draft | pass | pass |
| The next start remembers the saved global theme, never a project's | pass | pass |

The last three guard behavior that already worked. The first failure before the fix:

```
-   "accent": "#9ddccb",      expected: Pine on Driftwood, 17px
-   "bg": "#241f20",
-   "size": "17px",
-   "theme": "driftwood",
+   "accent": "#64355d",      received: Linen Cream, 22px
+   "bg": "#fffcf5",
+   "size": "22px",
+   "theme": "linen-cream",
```

## Full proof

`python3 scripts/proof.py` on the tested commit, in one cloud container, first run. Its report:

**Council proof: PASS**

Commit `fa7e25286ab1242e9f72d44e3813aa09f58e8a9f`, tree `5d74adfd73296f6423ab380582b04ae46aae5c23`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 538 tests passed, 0 skipped | 35 s |
| Front-end types | pass: no type errors | 16 s |
| Script tests | pass: 103 tests passed, 0 skipped | 47 s |
| Whole app build | pass: app and front end built | 416 s |
| Rust, coordinator and worker, and device tests | pass: 1202 tests passed, 14 skipped | 381 s |
| Orchestration without the desktop | pass: 1195 tests passed, 11 skipped | 296 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

## Not shown here

The tests check applied values in jsdom, not pictures. Webview zoom is covered only by the slider's value, not in a
real window. The integrated app still needs its own proof, an independent review and the existing visual approvals.
