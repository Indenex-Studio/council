# Council shell handoff

T616 owns the header, project picker, thread rail, activity pane and navigation.
The project picker opens project chat by default. Choosing a project-only destination from
Ask first opens the picker and continues to that destination. The mark opens threads
on small screens. The cog beside the picker opens Settings. The workspace tabs are Command, Focus, Work
(Operations, Map, Review, Timeline, and Board for a project with one), Inbox and Library (Studio, Artifacts, Files,
Knowledge, Parking lot). The Usage menu after them lists each account with its usage and state. A category shows the
page that is open. Projects that turned the Design Studio on ([design-studio.md](design-studio.md)) get Design,
last in Library. The tabs share the row with the picker, and get their own row at 1200 CSS pixels and below.
At 950 CSS pixels and below, the two side panes collapse.

The rail lists what is being built, one row for each feature: a card on the plan board with everyone who works on or
reviews it, or an owner's work without a card. `src/lib/features.ts` sorts them into Needs you, In progress, Ready to
test, Recently done (7 days, at most 8), Not on the board and Older. Rows stand under their part of the design tree,
and the part opens there. A row opens the conversation that matters most now, with the feature's workers, review, pull
request and docs above it (`FeatureBar.svelte`). The activity pane shows pending approvals and what runs now, with the
rest folded away. A project without a board gets the same list from its deliverables and workers.

## Integration

- Command and Focus use the same mounted Ask, project, group or thread view. Escape leaves
  Focus after every open layer has closed. A layer registers with openLayer in src/lib/layers.ts;
  a component that handles Escape itself calls preventDefault, which App respects. Returning to
  Command opens the project's last conversation (src/lib/ui131/continuity) at the place it was left.
- Studio opens visuals, Operations the worker workspace, and Map the same workspace on its map.
  Review opens src/views/ReviewDashboard.svelte. Timeline and Inbox are the two tabs of
  src/views/WorkspaceTimeline.svelte, over the shared data in src/lib/ui131/data.
  None of them answers a decision, authorizes a change or starts a job; they link to where that is done.
- The palette and Aa open the Appearance tab in Settings. Preserve T617's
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

## Back

The arrow in the header goes back through the pages that were open in this window, up to 50 steps, until the window
closes. `src/lib/back.svelte.ts` keeps them. App reports every change of page, and the Design Studio and its Plan
report the place, card, part or doc that is open, so each of those is a step too. Closing a card, part, doc or page of
the studio by hand takes its step away. Projects, workers and chats that are gone are passed over. So is what was removed from the Plan. What is open inside
other pages, such as a folder in Files, is no step.
