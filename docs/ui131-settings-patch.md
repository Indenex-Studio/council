# Saving settings without undoing newer ones

How Council changes its settings while it runs. The code is `src-tauri/src/settings_patch.rs`. It implements the
backend part of [ui131-preferences.md](ui131-preferences.md).

## The rule

Every save goes through `settings_patch::update`. It holds the settings' write lock while it reads the current settings, changes
them, validates them, writes the file and only then replaces the ones in memory. After an error both are as they were. Don't
write `st.settings` or call `Settings::save` anywhere else while Council runs. `worker.rs` does the same by itself for
"Always allow" websites.

`remote_set`, `backup_configure`, `devices_set`, `devices_default` and `runners_patterns` change their own fields this way.

## `preferences_patch(expected, changes)`

Answers `{ applied, settings }`, where `settings` are the current ones either way.

- Only `theme`, `theme_light`, `theme_dark`, `font`, `text_size`, `ui_zoom` and `ui_preferences`. Any other key is an error, and
  so are no keys, or other keys in `expected` than in `changes`.
- When a current value differs from `expected`, nothing changes and `applied` is false. Values are compared as JSON:
  the order of keys doesn't matter, and 1.0 is 1.
- It approves no requests, starts no work and sends no event.
- Paired devices may call it, as they may call `settings_set`. The desktop-only commands stay so.

`appearancePort.patch` in `state.svelte.ts` calls it. Appearance is never saved through `settings_set`, not even when this fails.

## `settings_set(settings, base)`

`base` is the copy the form was opened with. Only what differs between the two counts as edited.

- What wasn't edited stays as it is now, even where the form still shows an old value.
- When an edited setting was changed elsewhere meanwhile, nothing is saved and the error names it. Discard then shows the
  current settings.
- `command_allowlist` and `allowed_sites` are cleaned up (trimmed, `https://www.` removed) only when that list was edited. An
  untouched one stays exactly as it is, so an old spelling isn't mistaken for an edit.
- Remote, backup, sync and device settings, `ui_preferences` and `settings_version` are never taken from the form.
- Waiting requests are approved only when this save itself switches "Approve by itself" to Everything.
  Council checks again before each one, and leaves the rest for the user once Everything is off.

The form (`Settings.svelte`) sends one save at a time. Save clicked during another save waits, and then sends the form as it was at
the last such click. What was typed after it stays an unsaved edit. Discard cancels a waiting save. When a save ends, or when its error has made the form read the settings
again after Discard, it shows the current settings and keeps only what was typed since that Save or Discard. `mark` holds the form as
it was then. Without it, the old values that Discard puts back would look like new edits, and the next save would bring them back.

What the form sends in its tests is kept in `src-tauri/src/settings_form_payloads.json`, and the Rust tests replay it.

**Without `base`** (a page from before this change, such as one still open on a phone) Council can't tell an old value from a
choice. Such a page can still change the name, notifications, short replies, theme, font, text size and zoom. If any
other value it sends differs from the current one, nothing is saved and it is asked to reload. Settings it doesn't
send stay as they are; they used to go back to their defaults.

## `change_settings` (the coordinator)

After the user allows the card, the change is worked out again on the settings as they are then. If that gives
another change than the card showed ("3 → 8" when it is 1 by now), nothing is saved and the coordinator has to ask again.
Everything else that changed while the card waited is kept.
