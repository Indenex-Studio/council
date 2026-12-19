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

The exact, case-insensitive handle `@reviewer` always refers to the configured
seat, even if a former account was named Reviewer. Longer handles keep their
full names. A named mention of a removed, renamed or replaced reviewer is rejected.
Former reviewer names stay local to the project and are deleted with it.
When an older database has a dangling reviewer ID without a recorded name,
unrecognized standalone mentions remain blocked in that project even after
the setting is cleared or replaced. Ordinary messages, email addresses and
explicit mentions of the current reviewer still use the normal route.

Ask turns and retries queue per seat. Each reads the saved session after the
previous turn finishes. Stopping a queued reply cancels it before launch.
Different seats can still answer in parallel.

Ask prompt insertion allocates its exchange in SQLite. Answer receipts use
the prompt ID and seat ID. Legacy answers require an unambiguous exchange
before retry. Drafts and retry tokens are window-local. Sent messages survive restart.

## Seat controls

Generic thread Stop and Interrupt accept only worker IDs. Project seats require
the runner identity. Both desktop and Remote use T22's `seat_stop` and `seat_interrupt` arguments
`projectId`, `kind`, `id`, `accountId` and `generation`. Use the attached
`coordinator_runner` or `reviewer_runner` identity from the project chat.
The stored thread generation can advance when settings change while the
previous process remains attached. Keep Stop visible for that process
even with no account selected. Only the current runner can be interrupted.
When integrating T22, carry these snapshots through the paginated chat
response, including unchanged history reads. Keep its action and cache
guards and compare Stop against the locked receiver identity.

## T22 integration

Checked Studio T22 at `1bc7f7db0d751a645616b79bcceb4467868ea776`. This branch starts from the full-history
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
T38 shares T22's numbered migrations through threads.generation. Keep one
copy of each migration. Reserve the runner generation once under the worker
lock using the original thread snapshot. Pass that generation to T22 events
and status writes and keep T38's account and generation checks for session
writes. Ask seats use a separate generation column detected at startup.
No T22 commits are included here.
