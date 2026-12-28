# Appearance preferences for the redesign (PR #131)

`src/lib/ui131/preferences/index.ts` resolves, migrates and saves theme and typography choices. It is data only:
no component, style or live preference uses it yet.

## What works today

Reading and resolving. **Nothing can be saved yet**, not even the font: every save answers `unsupported` before anything is
sent. The backend can only replace all settings at once (`settings_set`). A font saved that way carries a copy of every other
setting from a moment ago, and can turn "Approve by itself" back from Nothing to Everything or undo a new worker limit.
There is no fallback to `settings_set`, and none may be added.

| Value | Kept in |
|---|---|
| Theme, light and dark theme, font, text size, zoom | their existing `Settings` fields |
| Weight, line height, letter and word spacing, project overrides | `ui_preferences`, a new field |

There is no `localStorage` copy: Remote, sync and backups would not see it.

## Required backend follow-up

This needs an owner for `settings.rs`, `commands.rs` and the other places that save settings. The field and the
command must arrive together: the front end takes `ui_preferences` in `settings_get` as the sign that both are there.

### 1. A command that changes only preferences

`preferences_patch(expected, changes)` answers `{ applied, settings }`, where `settings` are the current ones either way.

- `changes` may hold only `theme`, `theme_light`, `theme_dark`, `font`, `text_size`, `ui_zoom` and `ui_preferences`. Any other
  key is an error, and so is a different set of keys in `expected`. Approvals, limits and the rest can't be sent at all.
- While holding `st.settings.write()` from start to end: compare each `expected` value with the current one. If any differs,
  change nothing and answer `applied: false`. Otherwise copy the current settings, change those keys, validate them, save
  the file and only then replace the settings in memory. `worker.rs` adds an always-allowed website this way.
- Compare as JSON values, so the order of keys doesn't matter.
- An error means that nothing was changed.
- It has none of the side effects of `settings_set` (approving waiting requests, handoffs, notices).
- Remote may call it, as it may call `settings_set`. Regenerate `remote/dispatch.rs`.

### 2. Every other save under the same lock

The command is only as safe as the others. These read the settings, save the file and replace the settings in memory
without holding the lock throughout, so one of them can still undo a change made in between: `settings_set`, `remote_set`,
`backup_configure`, `devices_set`, `devices_default`, `runners_patterns` (`commands.rs`) and the settings save in `mcp/tools.rs`.

`settings_set` also has the reported problem by itself, already in today's app: `setTheme` and Save in `Settings.svelte` send whole
settings from the window's copy. Choosing a theme there can bring back approvals that another window or a phone turned off.
`setTheme` should use the new command. Save needs a check against stale settings, or to send only what was edited.
`settings_set` must also keep the current `ui_preferences`, as it does for `devices`.

### 3. The field

```rust
/// Appearance choices of the redesign. The front end owns the format (src/lib/ui131/preferences).
/// Empty = saved before they existed.
#[serde(default)]
pub ui_preferences: toml::Table,
```

- `Settings::default()` uses an empty table. The field needs its own `#[serde(default)]`, like `settings_version`, and
  must always be serialized.
- A free table, not a typed struct, so an older Council passes on values that a newer one wrote.
- `validate` should limit its size.
- `newer_files_keep_everything` expects every key that turns into a table to be dropped. Exempt this one.
  With the field added on a scratch copy, the record survived saving and loading, and this was the only settings test to fail.
- `Settings` in `api.svelte.ts` and `devmock.ts` get `ui_preferences`.
- **New installs.** Only the backend can tell a new install from an old one that never saved settings. When there is
  neither a settings file nor a database, start with `font = "lexend"`, `text_size = 16`, the redesign's two themes and
  `ui_preferences = { version = 1, preset = "open" }`. Don't put these in `Settings::default()`: it also fills in keys that
  older files lack, and would change the look of existing installs. The theme ids must exist in `themes.ts` first.

### Tests it needs

A patch between another save's read and write, and the reverse, keeps `auto_approve` and `max_workers` as last set, in the
file and in memory. A patch with any other key, or with an outdated `expected`, changes nothing.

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
- **Saving** rejects bad values and sends only the preferences that change, with the values they were based on. If those were
  changed elsewhere meanwhile, the save is worked out again on the current ones, three times at most, then answers `conflict`.
- Values it doesn't know are kept. A record from a newer Council is read as far as possible and never rewritten.
- **Reset** covers typography only. Globally it goes to Lexend Open (or `"classic"`) and leaves project overrides alone. For
  a project it removes the project's typography and keeps its theme.
- **Unreadable settings** give the classic look with `ok: false`. Never save that result.

## Using it (theme worker)

```ts
// Once for the app. Leave `patch` out until the backend has the command; saves then answer "unsupported".
// Never build it from settingsSet or app.saveSettings.
const preferences = createPreferenceStore({
  read: api.settingsGet,
  patch: (p) => invoke("preferences_patch", { expected: p.expected, changes: p.changes }),
});

// Shown now. Derive it from the settings already loaded; switching projects needs no request:
const look = resolvePreferences(app.settings, projectId);
applyThemeChoice(look.theme);            // follows the OS while it is "system"
const css = typographyCss(look.typography);

const r = await preferences.set({ project: projectId }, { line_height: 180 });  // null = inherit again
if (r.ok) app.settings = r.settings;     // then apply the look again
await preferences.resetTypography("global");
```

- `app.load` and `app.saveSettings` apply the global look themselves. Once projects can override it, both must
  apply the resolved look instead, or saving any setting drops the project's look from the screen. The same goes for the
  live preview in `Settings.svelte`.
- `applyThemeChoice` remembers the last theme for the next start, so after leaving a project apply the global one.
- `setPreferences`, `resetTypography` and `migratePreferences` return whole settings for previews. Never save those.
- `Settings.svelte` saves its whole draft. A preference saved while it has unsaved edits must also go into its draft and
  baseline, as `setTheme` there does, or Save puts the old one back.
- Code keeps `--mono`. Letter and word spacing are inherited, so set both to `normal` on code.
- `Markdown.svelte` shows bold at weight 650. Above about 550, bold needs to go up with the text.
- Atkinson Hyperlegible and IBM Plex Sans have two weights each. `typographyCss` picks the nearest one.
- When two windows change the same value, the later one wins. Different values are both kept.
- Overrides of a deleted project stay in the record, unused.
