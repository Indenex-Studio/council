# Navigation continuity (#131)

Nonvisual helpers for the redesign's shell (T616) and chat (T618). They keep the reader's place, the
keyboard focus and the way back when rails, views and projects change. Nothing in the app calls
`index.ts` yet. It adds no markup, styles, requests, timers or stored data.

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
- `app.focusItem` goes to whichever chat mounts next. `jumpTo` ties it to one conversation.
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
visit.current, visit.guard(fn), visit.leave()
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

## Hookup for the shell (T616)

1. **Rails.** Keep the centre column mounted when a rail opens, closes or collapses, and hide or remove only
   the rail. The scroller then keeps its place by itself. Make one `RailFocus` per rail: `opening()` before
   showing it, and `close(railElement, () => (app.rightOpen = false), () => showButton)` to hide it.
2. **Command and Focus** are the same conversation. Prefer changing the layout around one mounted chat. If it
   does remount, the chat hookup below restores it.
3. **Workers and Review.** To go back, use `viewOf(lastIn(projectId, ["project", "chat"]) ?? projectPlace(projectId))`.
   Check that the project is still in `projects.list`. A move that Remote missed while offline is only known
   once lists reload, so pass `exists` as well and skip groups that aren't in `projects.groupChats`. A chat in Ask also needs `chat.open(place.id)`.
4. **Index results** (`IndexView.svelte`, `open`): call `jumpTo(place, t.item_id)` instead of setting
   `app.focusItem`, together with step 1 below.

## Hookup for the chat (T618)

1. In `JumpNav.svelte`, take a `visit` and a `history` function as props. Replace the `positions` map, the
   `focusItem` lines and the `follow(...)` call with:

   ```ts
   let following: Following | undefined;
   $effect(() => {
     if (!scroller) return;
     const handle = visit.follow({
       scroller, mine, history, loadOlder: () => reveal?.(),
       refresh: (bottom, any) => { atBottom = bottom; hasMine = any; },
     });
     following = handle;
     return () => { handle.stop(); following = undefined; };
   });
   $effect(() => { void rows; void history(); following?.settle(); });
   ```

   `rows` is the rendered history (`timeline.view?.items` or `chat.view?.messages`).
2. `history` for a `Timeline`, and for the chats in `chat.svelte.ts`:

   ```ts
   historyOf(timeline.loading, timeline.verified, timeline.view?.has_older)
   historyOf(chat.loading, chat.contextReady, chat.view?.has_older)
   ```

   Don't treat a failed verification as an answer. The place, or the message to jump to, waits for the retry.

3. In the component that owns the chat, call `enter(place)` once per conversation and `visit.leave()` in its
   cleanup, after `stop()`. `Ask.svelte` isn't keyed, so enter again when its chat ID changes.
4. Put `data-keep-focus="composer"` on the message box. Call `visit.trackFocus(root)` on mount, and
   `visit.restoreFocus(root)` after mount and again after `settle()`. It acts once and never takes focus from
   another control. Skip `restoreFocus` when `layout.narrow` is set, or a phone opens its keyboard.
5. Keep `data-item`, `data-seat`, `.live` and the `before-final`, `sent`, `latest` and `unpin` events. Saved
   rows must stay direct children of the scroller, except for Ask's `.panels`.

Guard anything asynchronous that scrolls, focuses or navigates with `visit.guard(...)`. Actions keep going
through `timeline.mutate`, which checks permission itself.

## Limits

- After a restart every chat opens at the latest.
- An offset is in pixels. If a remount changes the column width, a place deep inside a long message can shift
  within that message. A chat that stays mounted doesn't shift.
