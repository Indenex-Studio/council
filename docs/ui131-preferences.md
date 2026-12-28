# Appearance preferences for the redesign (PR #131)

`src/lib/ui131/preferences/index.ts` resolves, migrates and saves theme, accent and typography choices.
`src/views/Appearance.svelte` is the editor.

Mount `src/views/Appearance.svelte` without props inside a scrollable page. Settings mounts this same
component in its Appearance section. T616 owns the two-row shell, centered tab list and horizontal
tab scrolling. The appearance component does not mount navigation or change the active project.

## Saving

The editor saves through `preferences_patch`, which changes only appearance and never carries approvals or limits. Its rules are in
[ui131-settings-patch.md](ui131-settings-patch.md). `appearancePort.patch` in `state.svelte.ts` connects it. There is no
fallback to `settings_set`, which sends whole settings, and none may be added. With a backend that lacks the command, every
save answers `unsupported` before anything is sent, and the editor says so.

| Value | Kept in |
|---|---|
| Theme, light and dark theme, font, text size, zoom | their existing `Settings` fields |
| Accent, weight, line height, letter and word spacing, project overrides | the `ui_preferences` record |

There is no `localStorage` copy: Remote, sync and backups would not see it.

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
Unsaved typography and zoom stay while another Settings section is open, without being shown or saved. Leaving Settings drops them.
A scoped preview never updates the global startup theme cache.
The editor uses the preference store in `state.svelte.ts`. Colors save immediately, and
staged typography and zoom are worked out on freshly read settings. Settings keeps those values when saving
an unrelated draft. When two windows change the same value, the later one wins. Different values are both kept. Older clients or
backups without the table can clear the record. Deleted projects leave unused overrides behind.
