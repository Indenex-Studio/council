# The parking lot

A project's parking lot holds what the user wants to come back to. Parking never starts work: no scan,
worker, schedule or heartbeat acts on a card. Something happens only when the user picks one up.

## Categories

Each card from `parked_list` has a `category`. It is separate from the status (parked, next, doing, done,
dropped), which only says how far along the card is.

| `category` | What it holds | Where it belongs |
|---|---|---|
| `mine` | Ideas the user proposed in their own words, and everything they saved by hand, an assistant's message too | The default view |
| `missed` | A specific request of the user's, or a promise made to them, that seems to have been overlooked | A view of its own |
| `legacy` | Older cards that can't be shown to be the user's | Under All, so they can be recovered |

The field is optional. A client that doesn't know it can ignore it, and a client that gets no category, or
one it doesn't know, should treat the card like `legacy`. `source_kind`, `source_id` and `source_item`
still lead to the conversation and the message.

## Who said it

A row stored as `user` isn't proof that the user wrote it. Worker briefs, the coordinator's messages to
workers, Council's prompts and group chat summaries are stored the same way. So Council records each
message that a message box sends (`human_sends`: the send's id and the project it was sent in). Buttons that
send a ready-made text send no id, and aren't recorded. A group chat can move to another project, so Council
also keeps which project each of its messages was written for (`message_projects`). A message only counts for
that project, whoever wrote it, and the model that looks for cards sees only that project's messages.

Before Council adds a card by itself, `Store::add_proposed` checks in one transaction that:

- the message is in the named conversation, which is in the card's project now and was when it was sent
- the user typed the message, or for a promise, that an assistant wrote it in the project chat or a group chat
- the quoted words are in it, as the writer's own (`parking/evidence.rs`): not in a quoted line, code block,
  pasted block, copied chat line or quotation marks, and not where the user only repeats what an assistant said
- the title is about the quoted words
- it repeats no card on the board, dropped and done ones included, and none the user deleted

Text the user pastes back from an assistant earlier in the same conversation doesn't count either. When any
check fails, no card is made.

A card keeps the words it rests on (`evidence`, not sent to clients). Two cards from one message are the same
idea when they rest on the same part of it, whatever their titles say, so a dismissed idea doesn't come back
under a new title. Another idea in the same message is still parked. Between messages, titles are compared.

## What adds cards

| Path | Result |
|---|---|
| The user saves a card or a message | `mine`. The conversation must be in the project and hold the message. If that very card is already there, it becomes `mine` and keeps its status, text and link, or comes back if it was dropped. Another card with the same title doesn't stop the save |
| `park_idea` (coordinator, reviewer, worker) | `mine`, only with the user's exact words from the caller's own conversation. Otherwise it is refused, with the reason |
| Scan after a turn, or "Look for side ideas" | `mine`, from new messages the user typed. Without any, no model is asked |
| The same scan, for overlooked requests | `missed`, see below |
| "Index older conversations" | Index entries only, no cards |

The index and the ideas have a cursor each (`park_scans`: the conversation's id, and `ideas:` with the id).
They share one model call when both are at the same place. Turning one off doesn't make it skip messages.

## Overlooked requests

Only the project chat and group chats are read. What a worker still means to do is its own work. A request or
promise is considered when:

- it is between 24 hours and 14 days old
- the user has said something else since, and got an answer to that
- the conversation is quiet: nothing running, queued, half sent, waiting for approval or held by a usage limit
- the whole conversation since then fits in what the model reads

A model reads from there to the end, so a later answer counts whichever scan saw it. A finding must name the
message, quote it, name the later message where the user moved on, and be certain. Code checks each of these.
It drops the finding when an unfinished worker, one active since the request, a follow-up, an open question, a
waiting note or a card seems to be about the same subject.

By itself this runs at most once a day per conversation. While there is an open finding, each new message is
read, with no waiting time, also one the user sends only to the second seat or posts without starting a round.
When a later reply settles the finding, its card moves to done. That only happens to a card nobody has edited
or moved. `missed:` with the conversation's id keeps the last message that was read.

When anything is said while the model is reading, its answer is thrown away and it reads once more. When the
call fails, the messages still count as unread. A generated summary is left out: it neither asks for, answers
nor settles anything.

## Older cards

No card is deleted, moved or reworded. A card with the name of a person on it was saved by hand, because no
other path used that name: it becomes `mine`. Cards labelled "Caught automatically", Coordinator, Reviewer,
Worker or "Thread N: …" become `legacy`, as do cards without a label. A category that is already set stays.

## Limits

- Messages from before this version have no recorded send, so they never lead to an automatic card. They are
  still read as context, and the user can save any of them.
- A title in quite other words than the message is refused, and so is a quote of a single word.
- Code proves who said the words. Whether they are a side idea, or a request was really overlooked, is still a
  model's judgement.
- Whether other work covers a request is a comparison of words, set to err towards yes. Some overlooked requests
  are therefore not found.
