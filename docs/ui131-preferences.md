# Appearance preferences for the redesign (PR #131)

`src/lib/ui131/preferences/index.ts` resolves, migrates and saves theme and typography choices. It is data only:
no component, style or live preference uses it yet.

## What works today, and what needs a schema change

| Value | Kept in | Today |
|---|---|---|
| Theme, light and dark theme, font, text size, zoom | their existing `Settings` fields | works |
| Weight, line height, letter and word spacing | `ui_preferences` | needs the follow-up below |
| Project overrides (theme and typography) | `ui_preferences` | needs the follow-up below |

`Settings` in `settings.rs` has no such field, and serde drops fields it doesn't know. A save would seem to work and
lose the values, so until `settings_get` returns `ui_preferences` those saves are refused with `unsupported` before
anything is written. There is no `localStorage` copy: Remote, sync and backups would not see it.

## Required follow-up in `settings.rs`

One field, no command and no database change:

```rust
/// Appearance choices of the redesign. The front end owns the format (src/lib/ui131/preferences).
/// Empty = saved before they existed.
#[serde(default)]
pub ui_preferences: toml::Table,
```

- `Settings::default()` uses an empty table. The field needs its own `#[serde(default)]`, like `settings_version`, and
  must always be serialized: an empty table is how the front end knows that the backend keeps the record.
- A free table, not a typed struct, so an older Council passes on values that a newer one wrote.
- `validate` should limit its size.
- `newer_files_keep_everything` expects every key that turns into a table to be dropped. Exempt this one.
  With the field added on a scratch copy, the record survived saving and loading, and this was the only settings test to fail.
- `Settings` in `api.svelte.ts` and `devmock.ts` get `ui_preferences`.
- **New installs.** Only the backend can tell a new install from an old one that never saved settings. When there is
  neither a settings file nor a database, start with `font = "lexend"`, `text_size = 16`, the redesign's two themes and
  `ui_preferences = { version = 1, preset = "open" }`. Don't put these in `Settings::default()`: it also fills in keys that
  older files lack, and would change the look of existing installs. The theme ids must exist in `themes.ts` first.

## The record

```toml
[ui_preferences]
version = 1
preset = "classic"          # what unset spacing falls back to: "classic" or "open"

[ui_preferences.typography]  # global, only what was chosen
line_height = 180

[ui_preferences.projects."<project id>"]  # only what the project overrides
theme = "navy"
weight = 500
```

| Value | Unit | Range | Classic | Lexend Open |
|---|---|---|---|---|
| `font` | id in `fonts.ts` | | `inter` | `lexend` |
| `text_size` | px | 12–22 | 15 | 16 |
| `weight` | CSS weight | 300–700 | 400 | 550 |
| `line_height` | percent | 130–220 | 162 | 175 |
| `letter_spacing` | 1/1000 em | 0–120 | 0 | 20 |
| `word_spacing` | 1/1000 em | 0–300 | 0 | 100 |

## Rules

- **Precedence**, value by value: project, then global, then preset (spacing) or Council's old default (the rest). Zoom is
  global only.
- **Existing installs look the same.** Theme, font, text size and zoom are used as saved, and unset spacing is classic.
  Every save has always written the defaults too, so a saved `inter` may or may not be a choice. It is reported as
  `unrecorded` and kept.
- **Migration** only stamps the version and the classic preset. It happens with the first save that needs the record.
- **Reading never writes.** A number out of range is used at the nearest bound; any other bad value is skipped. Both are
  listed in `issues` and stay stored until that value is changed.
- **Saving** rejects bad values, changes only what was asked for and keeps values it doesn't know. A record from a
  newer Council is read as far as possible and never rewritten.
- **Reset** covers typography only. Globally it goes to Lexend Open (or `"classic"`) and leaves project overrides alone. For
  a project it removes the project's typography and keeps its theme.
- **Unreadable settings** give the classic look with `ok: false`. Never save that result.

## Using it (theme worker)

```ts
// Once for the app:
const preferences = createPreferenceStore({
  read: api.settingsGet,
  write: async (s) => { await app.saveSettings(s); return app.settings!; },
});

// Shown now. Derive it from the settings already loaded; switching projects needs no request:
const look = resolvePreferences(app.settings, projectId);
applyThemeChoice(look.theme);            // follows the OS while it is "system"
const css = typographyCss(look.typography);

await preferences.set({ project: projectId }, { line_height: 180 });  // null = inherit again
await preferences.resetTypography("global");
```

- `app.load` and `app.saveSettings` apply the global look themselves. Once projects can override it, both must
  apply the resolved look instead, or saving any setting drops the project's look from the screen. The same goes for the
  live preview in `Settings.svelte`.
- `applyThemeChoice` remembers the last theme for the next start, so after leaving a project apply the global one.
- `Settings.svelte` saves its whole draft. A preference saved while it has unsaved edits must also go into its draft and
  baseline, as `setTheme` there does, or Save puts the old one back.
- Code keeps `--mono`. Letter and word spacing are inherited, so set both to `normal` on code.
- `Markdown.svelte` shows bold at weight 650. Above about 550, bold needs to go up with the text.
- Atkinson Hyperlegible and IBM Plex Sans have two weights each. `typographyCss` picks the nearest one.
- As with every settings save today, the last writer wins between two computers or windows.
- Overrides of a deleted project stay in the record, unused.
