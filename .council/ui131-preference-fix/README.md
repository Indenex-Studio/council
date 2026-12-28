# UI131: atomic appearance saves (T780)

**Being updated for T790-1 and T790-2.** The patches here are new; the hashes, trees and proof below are still those of the earlier version.

`fix.patch` adds the missing `preferences_patch` command to T769's combined tree and connects the Appearance editor to it. Theme,
accent, font, spacing, text size and zoom can now be saved without sending any other setting. Only this folder was added to the
branch. No source branch was changed, and nothing was merged or released.

| | |
|---|---|
| Base commit | `afa015e47d5ddbfa2a7ae506106873cc41c8487a` |
| Depends on | T769 `combined.patch` at `611d6c5706faac89a7c3e2c241bf7aaaeb67153e` (contains T623 and T629) |
| Tree with `combined.patch` | `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1`, verified |
| Tree with `fix.patch` on top | `db7f2535d697d53f72798864eb95526337e4726e` |
| `fix.patch` SHA-256 | `ae382f063cb5298d0d0e1d88fbe16791bb9ffaa141a063e2ad58d871e4c5b54b` |
| Contract | `docs/ui131-preferences.md` at `fee61f7dbbe0d5baaf8bd704297a932f64a33e0a` |

## Apply it

```bash
git fetch origin main claude/council-t769-ui-131-combined-six-section-integration claude/council-t780-ui131-atomic-appearance-save-integration
git show 611d6c5706faac89a7c3e2c241bf7aaaeb67153e:.council/ui131-integration/combined.patch > /tmp/combined.patch
git show origin/claude/council-t780-ui131-atomic-appearance-save-integration:.council/ui131-preference-fix/fix.patch > /tmp/fix.patch
git switch --detach afa015e47d5ddbfa2a7ae506106873cc41c8487a
git apply --index /tmp/combined.patch && git write-tree   # 51f5fc54…
git apply --index /tmp/fix.patch && git write-tree        # db7f2535…
git commit -m "UI131 combined candidate with appearance saves"
python3 scripts/proof.py --setup && python3 scripts/proof.py
```

## What changed

- **`preferences_patch(expected, changes)`** as in the contract: the same keys on both sides, appearance keys only, compared as JSON
  under the settings write lock, validated and saved before memory changes. Answers `{ applied, settings }`. No side effects.
  `ui_preferences` is accepted, because T629's storage is in the combined tree. `settings.rs` needed no change.
- **Every other settings save** in `commands.rs` and `mcp/tools.rs` now holds that lock from reading to replacing.
- **Settings page.** Save also sends the copy the form was opened with. Only what was edited changes. If an edited setting was
  changed elsewhere meanwhile, nothing is saved and the message names it. The layout is the same.
- **Approved coordinator changes** are worked out again on the settings as they are when the user answers. If that is another change
  than the card showed, nothing is saved.
- **Remote.** Dispatch is regenerated. Paired devices can call `preferences_patch`; the desktop-only list is unchanged.
- `appearancePort.patch` is set in `state.svelte.ts`. There is no fallback to `settings_set`.

Details are in `docs/ui131-settings-patch.md`, inside the patch.

## Behaviour to know when reviewing

**Pages from before this change** (such as one still open on a phone) send no opening copy, so an old value can't be told from a
choice. They can still change the name, notifications, short replies, theme, font, text size and zoom. If any other value they send
differs from the current one, the save is refused and they are asked to reload. This also stops such a page from
turning approvals off, until it is reloaded.

## Tests

- Rust, `settings_patch_tests.rs` (15): approval off and worker count changed before, during and after another save; four writers at
  once; stale patches and forms; every non-appearance key refused; bad values; failed writes; old clients; which commands
  paired devices get; coordinator changes allowed, declined, outdated and not writable. Each compares the file with memory.
- Front end: `Settings.save.mounted.test.ts` (3, new), plus new ones in `uiPreferences.test.ts` and `Appearance.mounted.test.ts`. The
  appearance tests now use the real port and a preview backend with the same rules, in place of a stand-in.

## Proof

**Council proof: PASS**

Commit `6b66963d8185ea817c28397b427b6c7d4da8d90b` (local only), tree `db7f2535d697d53f72798864eb95526337e4726e`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 805 tests passed, 0 skipped | 43 s |
| Front-end types | pass: no type errors | 12 s |
| Script tests | pass: 103 tests passed, 0 skipped | 42 s |
| Whole app build | pass: app and front end built | 27 s |
| Rust, coordinator and worker, and device tests | pass: 1218 tests passed, 14 skipped | 279 s |
| Orchestration without the desktop | pass: 1211 tests passed, 11 skipped | 243 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

An earlier proof, of tree `71ad25f7cae74db273433d0fa48409b268a0b924`, failed one check: the offline harness didn't compile, because it only
includes public modules and `settings_patch` was private. The module is now public and one test no longer needs the remote module.
All other checks passed in that run too.

## Left open

1. `docs/ui131-preferences.md` and comments in `preferences/index.ts` still say that nothing can be saved. Both are outside this
   task's scope; the new document says so.
2. `projects::approve_waiting` doesn't look again between requests. If "Everything" is turned off while it works through the
   waiting ones, it still finishes them. That was so before, and is in `projects/mod.rs`, outside this scope. This patch only
   checks once more before it starts.
3. A window doesn't hear of a save made in another window until it reloads its settings, as before. It can no longer undo that save.
4. Not tested: a call through a running Council Remote server (the tests check the generated dispatch), a real phone, real accounts.
