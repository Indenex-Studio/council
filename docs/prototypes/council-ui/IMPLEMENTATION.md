# Implementation prompt for Council

Use this offline prototype to guide a production UI redesign. Read current repository instructions and inspect the existing Svelte and Tauri implementation. Keep demonstration data, storage keys, simulated actions and sample media confined to this folder.

## Priorities

1. Make chat the default workspace. Preserve the project, conversation, scroll position and draft while switching views. Keep keyboard navigation accessible with visible focus indicators and Ctrl+K or Cmd+K search.
2. Start with Linen / Cream, warm side panels and Lexend Open spacing. Offer Driftwood, project overrides and adjustable weight, type size and spacing with a typography-only reset. Respect existing preferences and keep code monospaced.
3. Share one data model across Command, Operations, Map, Timeline and Monitor. Separate unconfirmed activity from running workers. Surface the last confirmed event, device, role and hold reason. Let users trace blocked work to the owner and source conversation.
4. Bind review findings, tests, visual changes and decisions to a specific revision. Preserve the existing permission model. Worker launches and approvals must use the existing validated flows. Reading an update must never launch a job or authorize a change.
5. Preserve the source conversation for bookmarks. Allow reviewers to compare visual changes and annotate frames. Keep media local unless explicitly shared. Avoid polling inactive views or playing hidden media.

## Delivery

Map current components to the proposed views, then implement one independently reviewable slice at a time. Preserve worker scheduling, permission profiles and keyboard shortcuts. Keep the installed app and release pipeline untouched during review.

Show desktop and narrow layouts. Verify keyboard navigation, long titles, large queues, stale status, reconnects, unavailable media, project isolation and preference persistence across restart. Opening a view must not trigger an external write.

Follow the repository's cloud-only proof and independent review process. Supply a matching proof report and disclose any gaps. Leave release decisions to the project owner.

