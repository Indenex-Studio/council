# Inline reply integration

All four local and Remote send commands take optional `replyTo` and `sendId`.
The selection comes from the stored row's `reply_source`. Display that snapshot
and return only its `{ id, revision }`. The server checks the full source and
conversation again. A changed source requires selecting Reply again. Persisted
`reply` snapshots from older builds still render. Refresh older cached rows
that lack `reply_source` before enabling Reply.

Keep the same random `sendId` for an unchanged draft after an error. The server
binds it to the conversation and contents. Ask stores one prompt and a receipt
per seat. Group posts reuse one message. Project seats share a chat ID and each
thread records its own delivery state. A failed enqueue can be retried, an
accepted enqueue is skipped, and an interrupted enqueue with unknown outcome
requires checking the conversation. Acceptance means the local worker queue
accepted the message. Council cannot guarantee execution by an external CLI.
The server records the original routing in `send_routes`. Retrying with a
different account, seat set or project routing fails. Group posts pass the
selected seat in `only`. Before enqueue, Council checks the configured account
against the account that owns the running queue. A user bubble shows each
seat's recorded queue outcome. An interrupted send stays unconfirmed until
its outcome is known. The primary project row stores the delivery map as
well, since T22 can omit mirrored rows during the bounded read.

Drafts and retry tokens are window-local. Sent messages survive restart.

## T22 integration

Checked Studio T22 at `e1d70e056c2992021e34a70de4f59975bf892709`. This branch starts from the full-history
backend. All four views supply a reveal callback for a missing target when
`has_older` is true. Run `npx vitest run --config scripts/t22-replies.config.mjs` with the pinned
Studio commit available locally. The isolated Vite overlay reads the T22
ProjectTimeline, WorkerTimeline, Ask, GroupChat, their loaders, cache, API
and devmock from Git into memory. For each view it
seeds older rows before T22 applies its limit, mounts the T38 quote and
JumpNav, verifies the initial 40 rows, then clicks through to the old source
and checks that it receives the scroll and highlight.
It exercises T22's actual client expansion with the devmock data source.
The combined native build remains an integration check.

When combining the branches, keep T22's paginated stores and its existing
`JumpNav` callbacks. In ProjectTimeline and WorkerTimeline they return
`timeline.older(true)`. In Ask and GroupChat they return
`chat.older(undefined, true)`. The callback must return the expansion promise.
Keep the `registerTimeline` effect in JumpNav so quote clicks await the same
expansion, then Svelte's render, and stop on a conversation switch. Retain
T22's unpin listener. Move the project and worker composer and quote controls
into the corresponding timeline components. Use one draft per conversation
with T22's forget hooks. Invalidate cached previews without source revisions.
No T22 commits are included here.
