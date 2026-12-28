# UI131 combined candidate (T769)

One patch from `main` with T616–T620 and T622, each with its correction, on top of T623, T624, T625 and T629.
Integration testing only, not an independent review. Nothing was merged, and no source branch was changed.

| | |
|---|---|
| Base | `afa015e47d5ddbfa2a7ae506106873cc41c8487a` |
| `combined.patch` SHA-256 | `7fcc91a0dd72a7fe1a398ad6ce4435963ab247239cebb3a9e45699f63b198245` |
| Tree after applying | `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1` |
| Exact inputs | `inputs.txt` (commits, trees, correction hashes, corrected trees) |

## Apply it

In a clean checkout of this repository:

```bash
BRANCH=claude/council-t769-ui-131-combined-six-section-integration
git fetch origin main "$BRANCH"
git show "origin/$BRANCH:.council/ui131-integration/combined.patch" > /tmp/combined.patch
sha256sum /tmp/combined.patch                # as above
git switch --detach afa015e47d5ddbfa2a7ae506106873cc41c8487a
git apply --index /tmp/combined.patch
git write-tree                               # must print the tree above
git commit -m "UI131 combined candidate"     # the proof needs a commit
python3 scripts/proof.py --setup && python3 scripts/proof.py
```

The commit hash differs each time; the tree is what identifies the result.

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

The full proof passed on its first run, in a checkout made by applying this patch to `main`:

**Council proof: PASS**

Commit `099e1f5b98d7c71967dffba639ab2d77ba930338`, tree `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 799 tests passed, 0 skipped | 47 s |
| Front-end types | pass: no type errors | 15 s |
| Script tests | pass: 103 tests passed, 0 skipped | 45 s |
| Whole app build | pass: app and front end built | 321 s |
| Rust, coordinator and worker, and device tests | pass: 1203 tests passed, 14 skipped | 343 s |
| Orchestration without the desktop | pass: 1196 tests passed, 11 skipped | 304 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

Also run, outside the proof:

- `scripts/search-jump/check.py` in Chromium: 24 of 24 jumps passed, at 320, 390, 1100 and 1440 px, with and without the banner.
- Command, Focus, Studio, Operations, Review and Appearance in Chromium, at 1440 px in both themes and 390 px in Linen Cream:
  no page errors, and the page never overflowed the window. This used the browser preview's synthetic data.
- With T618's original `ProjectTimeline.svelte` put back, four Escape tests fail. They pass with the change above.

## Blockers and gaps

1. **Blocker: theme, accent, font, text size and zoom can't be saved.** On `main` theme, font, text size and zoom can. The backend needs
   `preferences_patch`, described in `docs/ui131-preferences.md`. Without it the only way is to send all settings, which can
   undo a newer approval setting. That is a backend change, outside this task. When it exists, set `patch` on
   `appearancePort` in `src/lib/state.svelte.ts`. New installs do start with Linen Cream and Lexend Open.
2. The other Settings sections still save all settings at once, as on `main`. The same document covers this.
3. T624's `continuity/index.ts` is included but not connected; the shell and chat keep their own way back. Its fixes to
   reading positions do work.
4. T621 (Timeline) isn't an input, so Timeline shows T616's plain list. The shell's Map tab also shows T616's list; T619's
   map is under Operations.
5. In a low window the Appearance editor's sticky footer covers one slider row until you scroll. T617 has the same footer
   rule; the shell's header makes it more likely. Not changed: it is a design matter.
6. In the browser preview Review says "unavailable", because the preview has no `threads_list`. T620 alone does the same. No
   mock data was added. Its mounted tests pass.
7. Not tested: real accounts, real workers, Council Remote on a phone, real video decoding in WebKitGTK. The combined look still
   needs the user's sign-off.
