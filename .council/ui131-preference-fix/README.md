# UI131: atomic appearance saves (T780)

`fix.patch` adds the missing `preferences_patch` command to T769's combined tree and connects the Appearance editor to it. Theme,
accent, font, spacing, text size and zoom can now be saved without sending any other setting. Only this folder was added to the
branch. No source branch was changed, and nothing was merged or released.

Updated for the release blockers T790-1 and T790-2. There are two patches with the same T790 fixes:

| | `fix.patch` | `t789-increment.patch` |
|---|---|---|
| Contains | all of T780, T790 fixes included | only the T790 fixes |
| Goes on top of | T769 `combined.patch` at `611d6c5706faac89a7c3e2c241bf7aaaeb67153e` | T789 `.council/ui131-integration-2/combined.patch` at `99391500fe5240b58906e79169aa02cbc7c3c755`, which has the earlier T780 |
| Tree before | `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1`, verified | `20d9d8aded759324139d2f22e07461059c51f025`, verified |
| **Tree after** | `d0d54acc2989dc9a16aa9a6a6c7386fd38684369` | `656c003232107571b5a055cad1992609ad6f064b` |
| SHA-256 | `844c00050ca45b8b28e0c80ff06d0f04a32d47bdf5d1bea8adfc6d8e26c2a622` | `2083bb6b9212e924a0f2ef6d98b0804c5ab9c38305a8dc9f9022821634833243` |
| Full proof | PASS | PASS |

Both start from `afa015e47d5ddbfa2a7ae506106873cc41c8487a` and gave these trees in a clean checkout. Use one or the other, not both.
The contract is `docs/ui131-preferences.md` at `fee61f7dbbe0d5baaf8bd704297a932f64a33e0a`.

## Apply it

```bash
git fetch origin 99391500fe5240b58906e79169aa02cbc7c3c755 claude/council-t780-ui131-atomic-appearance-save-integration
git show 99391500fe5240b58906e79169aa02cbc7c3c755:.council/ui131-integration-2/combined.patch > /tmp/combined2.patch
git show origin/claude/council-t780-ui131-atomic-appearance-save-integration:.council/ui131-preference-fix/t789-increment.patch > /tmp/t789.patch
git switch --detach afa015e47d5ddbfa2a7ae506106873cc41c8487a
git apply --index /tmp/combined2.patch && git write-tree   # 20d9d8ad…
git apply --index /tmp/t789.patch && git write-tree        # 656c0032…
git commit -m "UI131 combined candidate 2 with T790 fixes"
python3 scripts/proof.py --setup && python3 scripts/proof.py
```

For the T769 tree, do the same with `.council/ui131-integration/combined.patch` at `611d6c57…` and `fix.patch`.

## The T790 fixes

- **T790-1, old values coming back.** Discard during a save put the old approvals back in the form. When the save ended, the form took them
  for something typed meanwhile, and the next save of any setting turned Everything on again. The form now remembers what it held at the
  last Save or Discard, and keeps only what was typed since. After a conflict, Discard while the settings are being read again also
  ends on the current ones. A second Save during a save now waits for the first.
- **T790-2, untouched lists.** The page rewrote both lists on every save (`www.example.com` to `example.com`, spaces trimmed), which
  counted as an edit. So a name save changed the website list, or failed when another window had added a site. The backend
  trimmed the commands as well. Now only a list that was edited is cleaned up.
- What `settings_set` does was moved to `settings_patch::save_form`, so tests can run it with its side effects.

| Scenario, on the mounted page | Before | After |
|---|---|---|
| A: approvals all to off, Save, Discard during it, then save a name | fails | form and store stay off |
| B: Discard while reading again after a conflict | fails: old worker limit | current approvals and limit, later typing kept |
| C: name save with untouched `www.example.com` and ` make test ` | fails: rewritten | both exact |
| D: the same while another window adds a site and a command | fails: refused | saved, nothing lost |

"Before" is the new tests on T789's page: 7 of the 10 in the file fail there. With the old trimming, 2 of the 18 Rust tests fail.

**Real payloads.** The page tests keep what the form sends in `src-tauri/src/settings_form_payloads.json` (synthetic data). A Rust test
replays it through `save_form`, with a request waiting on a running worker: each result matches the page tests, and
the request is never answered. Another test shows that only a deliberate switch to Everything answers it.

## What T780 changed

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

- Rust, `settings_patch_tests.rs` (18): approval off and worker count changed before, during and after another save; four writers at
  once; stale patches and forms; every non-appearance key refused; bad values; failed writes; old clients; which commands
  paired devices get; coordinator changes allowed, declined, outdated and not writable. Each compares the file with memory.
- Front end: `Settings.save.mounted.test.ts` (10, new), plus new ones in `uiPreferences.test.ts` and `Appearance.mounted.test.ts`. The
  appearance tests now use the real port and a preview backend with the same rules, in place of a stand-in.

## Proof

Both ran in one cloud container, one after the other, each passing on its only run.
Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

**T789 plus `t789-increment.patch`. Council proof: PASS**

Commit `2d0e1dd74fcfb4ea25c7194c22148bcda9702132` (local only), tree `656c003232107571b5a055cad1992609ad6f064b`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

**T769 plus `fix.patch`. Council proof: PASS**

Commit `658ceffb3794e4780e11352d56286d78a2a3f4d8` (local only), tree `d0d54acc2989dc9a16aa9a6a6c7386fd38684369`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

| Check | On T789 | On T769 |
|---|---|---|
| Front-end tests | pass: 846 passed, 0 skipped (54 s) | pass: 812 passed, 0 skipped (43 s) |
| Front-end types | pass: no type errors (14 s) | pass: no type errors (10 s) |
| Script tests | pass: 103 passed, 0 skipped (45 s) | pass: 103 passed, 0 skipped (39 s) |
| Whole app build | pass (320 s) | pass (51 s) |
| Rust, coordinator and worker, and device tests | pass: 1221 passed, 14 skipped (367 s) | pass: 1221 passed, 14 skipped (321 s) |
| Orchestration without the desktop | pass: 1214 passed, 11 skipped (266 s) | pass: 1214 passed, 11 skipped (260 s) |
| Artifact sandbox in the real app | pass (9 s) | pass (7 s) |
| Real app opens, closes and reopens | pass, Everything kept (41 s) | pass, Everything kept (41 s) |

## Left open

1. `docs/ui131-preferences.md` and comments in `preferences/index.ts` still say that nothing can be saved. Both are outside this
   task's scope; the new document says so.
2. `projects::approve_waiting` doesn't look again between requests. If "Everything" is turned off while it works through the
   waiting ones, it still finishes them. That was so before, and is in `projects/mod.rs`, outside this scope. This patch only
   checks once more before it starts.
3. A window doesn't hear of a save made in another window until it reloads its settings, as before. It can no longer undo that save.
4. Not tested: a call through a running Council Remote server (the tests check the generated dispatch), a real phone, real accounts.
5. Editing one line of the website list still cleans up the whole list, as on `main`. An existing `www.example.com` then becomes
   `example.com`, which also covers its other subdomains. The form shows this after the save.
