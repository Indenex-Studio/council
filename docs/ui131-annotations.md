# Frame notes: how to use the data model

`src/lib/ui131/annotations/index.ts` holds private notes on a project's visuals. It draws nothing and nothing
uses it yet; Visual Studio (T622) is meant to. Tests: `index.test.ts` beside it.

## Using it

```ts
// After the <img> or <video> knows its natural size:
const target = bindVisual(project.id, visual, { width: video.videoWidth, height: video.videoHeight }, commit);
const draft = openDraft(target);        // a Svelte store: `$draft` is a DraftView
const at = toMedia({ x: e.clientX, y: e.clientY }, video.getBoundingClientRect(), target); // null on the bars
if (at) draft.add({ time, shape: { kind: "point", ...at }, text: "" });
const box = toView(note.shape, video.getBoundingClientRect(), target);                     // where to draw it
```

- **Revision.** `openDraft` gives one draft per project, visual and commit. `commit` is the full
  `Decision.signoff_sha` the visual was shown for, or null outside a sign-off. Notes never move to another revision.
- **Frame.** Pause first. `time` is in seconds and stored exactly: use `metadata.mediaTime` from
  `requestVideoFrameCallback` where there is one, else `currentTime`. For images it is null. One draft holds the
  notes of all frames, in the order they were added.
- **Coordinates.** Fractions of the picture, so they hold at any size. The element must use `object-fit: contain`
  and have no border or padding. `clamp` finishes a drag that ends outside; `rectBetween` makes its rectangle.
- **Media.** `mediaState(target, visuals, { commit, size, loadFailed })` says `current`, `stale`, `unavailable` or
  `unknown`. Council records no link between an image and the one that replaces it, so a newer visual in the same
  thread doesn't make the older one stale.
- **Finding drafts.** `listDrafts(projectId)` lists everything that takes up room, also when the media is gone, and
  `openDraft(summary.target)` opens it. Show drafts with `notes: 0` too: their notes were deleted, but `undo` can
  still bring them back when `canUndo` is set, and `discard` frees the room. `unreadable` holds the keys of damaged
  drafts; `discardUnreadable(projectId, key)` deletes one for good, so ask first.
- **Editing.** `add`, `update`, `remove`, `undo`. While someone types, pass `merge` so one undo takes the typing
  back. `discard` deletes the whole draft for good: ask first.

## What the view must show

Refused edits throw `AnnotationError` with a readable message and change nothing. Failed saves don't throw. The
edit stays in memory and the view says so:

| `problem` | Meaning | Offer |
|---|---|---|
| `unavailable` | Storage can't be reached. Saved notes may be missing from view | `retry()` reads them, or saves what is only in memory |
| `full` | No room for the notes | Delete other drafts, then `retry()` |
| `conflict` | Another window changed this draft | `resolve("mine")` or `resolve("stored")` |
| `unreadable` | The saved draft is damaged or from a newer Council. It isn't touched | `resolve("mine")` replaces it |

`retry()` returns true only when nothing is wrong any more.

Say that notes aren't saved whenever `saved` is false: closing the window then loses them. Stay subscribed while a
draft is on screen. `stale` in the view means the media no longer has the properties the notes were made on, so
`add` is refused.

## Limits

- Notes are kept in this window's `localStorage`. A phone on Remote has its own. They aren't synced, backed up, sent
  to workers or part of a sign-off. Sharing them would need its own explicit action.
- Deleting a project deletes its notes. A project deleted while this browser wasn't connected leaves them behind.
  Unpairing a browser keeps them there, so an unpaired device still holds what was written on it.
- Two windows saving in the same instant isn't covered; `localStorage` has no lock.
- 200 notes per draft, 4000 characters per note, 50 undo steps, and about 1 million characters for all drafts. When
  a draft fits only without its undo steps, the steps aren't kept across a restart. Notes are never dropped.
- Images and videos only. A note on an animated GIF or WebP is about the whole image, because browsers don't say
  which frame is showing. 3D models have no fixed picture to point at.
