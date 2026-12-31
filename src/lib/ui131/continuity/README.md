# Navigation continuity (#131)

Nonvisual helpers for the redesign's shell and chats. They keep the reader's place, the keyboard focus
and the way back when rails, views and projects change. `index.ts` adds no markup, styles, requests,
timers or stored data.

It remembers IDs, pixel offsets and carets for the last 64 conversations, in this window only. It never
holds message or draft text.

## What already exists and stays the owner

| Concern | Owner | Keep |
| --- | --- | --- |
| Remounts | `{#key}` on project + section and on thread ID in `App.svelte`, on project + seat accounts in `ProjectChat.svelte`, on thread ID in `ThreadView.svelte` | Each mounted chat has its own `Timeline` |
| Late reads, live replies, reconnects | `Timeline` and the shared stream map in `timeline.svelte.ts`, `ChatStore` in `chat.svelte.ts` | A disposed `Timeline` never publishes. Unfinished text survives a switch |
| Warm history | `historyCache.ts` | `onForget` announces deletions, `onMove` a group that is now in another project. Continuity listens to both |
| Following, opening, pinning a finished reply | `follow.ts` | Continuity wraps it. Never attach both to one scroller |
| Unsent text and images | `projectDraft(id)`, `draftFor("ThreadView:" + id, projectId)`, `groupDraft(id, project)`, `draftFor("ask:" + id)` | Use these as they are, with a composer in any view |
| Shortcuts | Ctrl+K in `App.svelte`, Ctrl+F in `ProjectTimeline.svelte`, Ctrl+Shift+Space in `voice.svelte.ts`, Enter in `enter.ts` | Unchanged |

## Gaps this fills

- `JumpNav` waited forever at a remembered message that had been deleted, and stopped following. Now the
  nearest remaining message takes its place, or the chat opens at the latest.
- `app.focusItem` went to whichever chat mounted next. `jumpTo` ties it to one conversation.
- Deleting a project left the positions of its threads and groups behind.
- Closing a rail or switching views dropped keyboard focus.
- Fixed in `follow.ts`, so it works in today's app too: scrolling to a tool run, a note or an unfinished
  reply didn't save the place. A place inside an unfinished reply is saved by its seat, so it holds when
  another reply above it grows or finishes. It goes by the reply's message ID when the stream has one, so an
  earlier reply that arrives late doesn't take its place.
- Also in `follow.ts`: when the row being read drops out of the loaded page or is deleted, the nearest row that
  is left stays where it was on screen.

## Contract

```ts
enter(place): Visit                       // on mount
visit.current, visit.guard(fn), visit.leave(), visit.opensAt
visit.follow(conversation): { settle(), stop() }   // instead of follow()
historyOf(loading, verified, hasOlder): History   // for conversation.history
visit.trackFocus(root): stop
visit.restoreFocus(root): boolean
jumpTo(place, itemId)                     // open a conversation at a message
lastIn(projectId, kinds?, exists?): Place | undefined
projectPlace, threadPlace, chatPlace, placeOf(view, askChat), viewOf(place)
new RailFocus(): opening(opener?), close(region, hide, fallback?)
```

The newest visit to a conversation owns its memory. Its predecessor's late callbacks do nothing. The same
conversation shown twice at once shares one memory, and only the newer copy writes it, loads history and
gets `refresh` calls. On a handover the caret and a message still to be found pass to the newer copy.

`history()` must say "loading" until the cached preview is verified, also after a try that failed. Until then a remembered place is kept,
even when its row is missing or already on screen, and nothing older is loaded.

## Where it is connected

| Where | What |
| --- | --- |
| `ProjectTimeline`, `WorkerTimeline`, `GroupChat` | `visitHere(place)` from `visit.ts` once per mount. The parents key them by conversation |
| `Ask.svelte` | Not keyed, so it enters again whenever its chat changes. A group chat shown in Ask enters by itself |
| `JumpNav.svelte` | Gets `visit`, the rendered `rows` and `history`. It calls `visit.follow` and `settle`, tracks focus in the element around the scroller, and gives focus back except on narrow screens |
| `App.svelte` | Command and Focus return to `lastIn(project)` if that thread or group still exists. One `RailFocus` per rail; every way of closing a rail goes through it. The centre column stays mounted |
| `IndexView.svelte` | `jumpTo(place, item)`, so a jump waits for its own conversation |

- A message box that should get its focus back has `data-keep-focus="composer"`.
- `history` must come from `historyOf(loading, verified, hasOlder)`, with `contextReady` as `verified` for the chats in
  `chat.svelte.ts`. A failed verification isn't an answer: the place, or the message to jump to, waits for the retry.
- `app.focusItem` still works for a page that sets it right before it changes `app.view`: the next chat to open takes it.
  Prefer `jumpTo`, which can't end up in another chat.
- In `ProjectTimeline`, `visit.opensAt` unfolds the worker updates that hold the message to open.
- Keep `data-item`, `data-seat`, `.live` and the `before-final`, `sent`, `latest` and `unpin` events. Saved
  rows must stay direct children of the scroller, except for Ask's `.panels`.

Tests of the connected app: `app.mounted.test.ts`.

Guard anything asynchronous that scrolls, focuses or navigates with `visit.guard(...)`. Actions keep going
through `timeline.mutate`, which checks permission itself.

## Limits

- After a restart every chat opens at the latest.
- An offset is in pixels. If a remount changes the column width, a place deep inside a long message can shift
  within that message. A chat that stays mounted doesn't shift.
