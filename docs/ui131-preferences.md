# Appearance preferences for the redesign (PR #131)

`src/lib/ui131/preferences/index.ts` resolves, migrates and saves theme, accent and typography choices.
`src/views/Appearance.svelte` is the editor.

Mount `src/views/Appearance.svelte` without props inside a scrollable page. Settings mounts this same
component in its Appearance section. T616 owns the two-row shell, centered tab list and horizontal
tab scrolling. The appearance component does not mount navigation or change the active project.

## What works today

Reading, resolving and previewing. **Nothing can be saved yet**, not even the theme: every save answers `unsupported` before
anything is sent, and the editor says so. The backend keeps the `ui_preferences` record, but it can only replace all settings at
once (`settings_set`). A font saved that way carries a copy of every other setting from a moment ago, and can turn "Approve by
itself" back from Nothing to Everything or undo a new worker limit. There is no fallback to `settings_set`, and none may be added.

| Value | Kept in |
|---|---|
| Theme, light and dark theme, font, text size, zoom | their existing `Settings` fields |
| Accent, weight, line height, letter and word spacing, project overrides | the `ui_preferences` record |

There is no `localStorage` copy: Remote, sync and backups would not see it.

## Required backend follow-up

This needs an owner for `settings.rs`, `commands.rs` and the other places that save settings. The
`ui_preferences` field is there, the command isn't. Once it is, set `patch` on `appearancePort` in `state.svelte.ts` and saving works.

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

`settings_set` also has the reported problem by itself, already in today's app: Save in `Settings.svelte` sends whole
settings from the window's copy. It can bring back approvals that another window or a phone turned off. Save needs a check against stale settings, or to send only what was edited.
`settings_set` must also keep the current `ui_preferences`, as it does for `devices`.

### Tests it needs

A patch between another save's read and write, and the reverse, keeps `auto_approve` and `max_workers` as last set, in the
file and in memory. A patch with any other key, or with an outdated `expected`, changes nothing.

## CSS contract

`src/lib/themes.ts` installs every key of `Tokens` as a root custom property. The shell can use these
values without branching on theme IDs. Use `--text` on the bar and inactive tabs. The active pair
remains independent of the chosen accent.

| Token | Linen Cream (`linen-cream`) | Driftwood (`driftwood`) |
|---|---|---|
| `--nav-bar` | #e5ceb0 | #332c2a |
| `--nav-tab` | #fff5e5 | #493e39 |
| `--nav-active` | #50362b | #ffc29d |
| `--nav-active-text` | #fffcf5 | #241f20 |
| `--bg` | #fffcf5 | #241f20 |
| `--sidebar` | #ecdfcb | #332c2a |
| `--surface` | #fff8ee | #2d2727 |
| `--text` | #382a28 | #fff0db |
| `--muted` | #68554c | #d0bdb0 |
| `--border` | #dbcab8 | #574842 |
| `--accent` (default) | #64355d | #ffc29d |
| `--accent-text` | #fffcf5 | #241f20 |
| `--code-bg` | #f4ebdc | #332c2a |

Paper and Deep navy use sidebar, surface, text and background respectively for the four navigation
tokens. The control accent also supplies `--selected` at 12% opacity in light themes and 18% in dark
themes. Pair `--accent-text` with `--accent` for filled controls.

Reading text uses `--font`, `--text-size`, `--text-weight`, `--text-leading`, `--letter-spacing` and
`--word-spacing`. Lexend Open sets these to Lexend Variable, 16px, 550, 1.75, 0.02em and 0.10em.
Use `--mono` and normal spacing on code. Lexend is bundled through Fontsource under SIL OFL 1.1
(see `public/lexend-OFL.txt`).

## Startup and storage

After restore and sync, before opening SQLite, Council initializes Linen Cream and Lexend Open only
when both the settings file and the database are absent. Existing files keep their original defaults.
`settings.rs` persists the versioned `ui_preferences` table. The frontend keeps global theme, font,
size and zoom in their original settings fields. Other choices use this table. The optional `accent`
key at the root or under a project accepts `default`, `clay`, `pine`, `ocean`, `rose` or `ochre`.
Omitting a project key inherits the global choice. The default accent uses the theme's own color.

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

## Integration

`applyCurrentAppearance` resolves the current project or thread from the view. The app effect runs
on view or settings changes, after the editor's own effect. While the editor is open in Settings,
`previewAppearance` holds its scope and unsaved changes, and `applyCurrentAppearance` keeps showing
them. Leaving the editor restores the current view's saved look.
A scoped preview never updates the global startup theme cache.
The editor uses the preference store in `state.svelte.ts`. When saving is possible, colors save immediately, and
staged typography and zoom are worked out on freshly read settings. Settings keeps those values when saving
an unrelated draft. When two windows change the same value, the later one wins. Different values are both kept. Older clients or
backups without the table can clear the record. Deleted projects leave unused overrides behind.
