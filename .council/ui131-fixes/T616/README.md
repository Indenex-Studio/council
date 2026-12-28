# T616 fixes: previews from Focus, and Escape

`fix.patch` changes behavior only. It touches no styles, layout or wording in the app.

| | |
|---|---|
| Base | `6af0af68a24cd7b5e9d93b0c9d98e5892ee1789a` (`codex/council-t616-ui-131-01-application-shell-and-navigati`) |
| Patch SHA-256 | `a944f1fd96b3e1fed2fa723178e7514d8d425b605e349ae5dbba0b45f32accff` |
| Tested tree | `6de377ca615306fe4a40433dbed6f0340c9edf48` |
| Tested commit | `8490e7b4f29575da2dc16028af6714336e57ebd1`, only in the worker's container; compare the tree instead |

To apply and check it on a clean checkout of the base:

```bash
git apply --check fix.patch && git apply --index fix.patch
git write-tree   # 6de377ca615306fe4a40433dbed6f0340c9edf48
```

## What changes

**R1, T697: a requested preview always shows.** `artifacts.show` now counts requests, and App leaves
Focus on each one. Before, App watched the open artifact's ID, so asking for the same one again did
nothing. Entering Focus still hides an open preview.

**R2: Escape closes only the top layer.** The new `src/lib/layers.ts` keeps the open layers in order:
chat index, dictation, full-size image, Recent and Group chats lists, and the quick switcher. App closes
the newest one and gives the keyboard focus back to what opened it. Escape reaches Focus and the rails
only when no layer is left.

- The project picker and native dialogs still close themselves first. Dictation started inside a dialog
  is cancelled before the dialog closes.
- A chat index covered by a rail on a narrow window waits until the rail is closed.
- Dictation is now cancelled by Escape even after its microphone button has left the screen.

## For integration

- **ChatIndex:** the patch registers it as a layer. If another branch's ChatIndex handles Escape itself and
  calls `preventDefault`, App respects that too, so either version works. That version must restore the
  keyboard focus itself.
- The patch adds a sentence about this to `docs/ui131-shell.md`.
- The integrated app still needs the existing visual approvals. This work doesn't replace them.

## Evidence

**Regressions:** `src/lib/focusLayers.mounted.test.ts` mounts the whole app, 15 tests.

| Code | Result |
|---|---|
| Base | 14 failed, 1 passed |
| Patched | 15 passed |

The one that passes on the base checks that App already respected `preventDefault`. After this comparison
only a type annotation in the test changed; the proof below ran the final file.

**Chromium:** in the dev preview with mock data, the index, dictation, Focus, Recent list and thread rail
each took one Escape, and the keyboard focus returned to the Index, microphone and Recent buttons. There
were no page errors. The full-size image and same-artifact preview were checked only in the mounted tests.

**Full proof:** `python3 scripts/proof.py` in one Claude cloud container, first run of this commit:

**Council proof: PASS**

Commit `8490e7b4f29575da2dc16028af6714336e57ebd1`, tree `6de377ca615306fe4a40433dbed6f0340c9edf48`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 508 tests passed, 0 skipped | 27 s |
| Front-end types | pass: no type errors | 11 s |
| Script tests | pass: 103 tests passed, 0 skipped | 44 s |
| Whole app build | pass: app and front end built | 289 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 352 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 283 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |
