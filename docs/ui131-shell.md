# Council shell handoff

T616 owns the two header rows, project picker, thread rail, activity pane and navigation.
The project picker opens project chat by default. Choosing a project-only destination from
Ask first opens the picker and continues to that destination. The mark opens threads and
settings on small screens. The ten workspace buttons stay in the scrolling header.
Projects that turned the Design Studio on ([design-studio.md](design-studio.md)) get an eleventh, last.
At 950 CSS pixels and below, the two side panes collapse.

## Integration

- Command and Focus use the same mounted Ask, project, group or thread view. Escape leaves
  Focus after every open layer has closed. A layer registers with openLayer in src/lib/layers.ts;
  a component that handles Escape itself calls preventDefault, which App respects. Returning to
  Command opens the project's last conversation (src/lib/ui131/continuity) at the place it was left.
- Studio opens visuals, Operations the worker workspace, and Map the same workspace on its map.
  Review opens src/views/ReviewDashboard.svelte. Timeline and Inbox are the two tabs of
  src/views/WorkspaceTimeline.svelte, over the shared data in src/lib/ui131/data.
  None of them answers a decision, authorizes a change or starts a job; they link to where that is done.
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
