# Council shell handoff

T616 owns the two header rows, project picker, thread rail, activity pane and navigation.
The project picker opens project chat by default. Choosing a project-only destination from
Ask first opens the picker and continues to that destination. The mark opens threads and
settings on small screens. The ten workspace buttons stay in the scrolling header.
At 950 CSS pixels and below, the two side panes collapse.

## Integration

- Command and Focus use the same mounted Ask, project, group or thread view. Escape leaves
  Focus after every open layer has closed. A layer registers with openLayer in src/lib/layers.ts;
  a component that handles Escape itself calls preventDefault, which App respects. The shell remembers the last conversation for
  the current project and checks thread and group membership before returning to it.
  T624 can replace that lookup with lastIn and viewOf once its visit tracking is wired.
  Keep existing chat draft stores and scroll management in charge.
- T618 owns the chat body. The width and wrap rules in App.svelte for the legacy unnamed
  chat scroller do not target the new Conversation region.
- Studio opens visuals. Operations opens orchestration. Parking lot opens parking.
  Map shows worker and reviewer relationships from the project store. Inbox lists open
  decisions and waiting threads. These links open the existing sources for any action.
- T620 and T621 can supply src/views/ReviewDashboard.svelte and
  src/views/WorkspaceTimeline.svelte, each accepting a project prop of type Project.
  ProjectLinks discovers these at build time. Until then Review opens the project's
  reviewer threads and Timeline orders threads by their latest update. Neither list
  assesses revisions, authorizes changes or runs jobs.
- Appearance, palette and Aa open the Appearance tab in Settings. Preserve T617's
  applyCurrentAppearance effect.
  WorkspaceHeader consumes --nav-bar, --nav-tab, --nav-active and --nav-active-text.
  T619 owns WorkersPane inside the resizable activity rail.

## Visual evidence

The working PNGs in .council/visuals/ui131/shell of commit 6af0af68 (not kept here) use Vite's synthetic project in headless
Chromium. working-main.png shows the existing app theme. The other captures use preview
CSS tokens for the approved themes and the bundled Lexend font in the browser only.
The failure capture injects a rejected dashboard read in the preview. The keyboard
capture shows Ctrl+K inside Focus. Desktop is 1440 by 960 and phone is 390 by 884.
The companion branches are not included. Check the integrated views again after landing.
