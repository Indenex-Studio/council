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
that project, whoever wrote it, and the model that looks for cards sees only that project's messages. It isn't told
the title of a group chat, or of any chat that was ever linked, because the title may be from another project. The
index shows a chat's title only next to entries of the project the chat is in now. When a chat moves while it is being
read, the answer is thrown away and nothing counts as read.

Before Council adds a card by itself, `Store::add_proposed` checks in one transaction that:

- the message is in the named conversation, which is in the card's project now and was when it was sent
- the user typed the message, or for a promise, that an assistant wrote it in the project chat or a group chat
- the quoted words are in it, as the writer's own (`parking/evidence.rs`): not in a quoted line, code block,
  pasted block, copied chat line or quotation marks, and not where the user only repeats what somebody else said
- the sentence means it (`parking/intent.rs`). For `mine` the user wants the thing or sets it aside for later. An
  order to do it now, a step of the work ("run the tests"), a question about it and something they don't want are
  refused. For `missed` they ask for it, and don't put it off or on hold
- the user didn't take it back in a later message, in any conversation of the project
- the title is about the quoted words
- it repeats no card on the board, dropped and done ones included, and none the user deleted

Text the user pastes back from an assistant doesn't count either, whichever conversation of the project it is from. When any
check fails, no card is made.

A card keeps the words it rests on (`evidence`, not sent to clients). Two cards from one message are the same
idea when they rest on the same part of it, whatever their titles say, so a dismissed idea doesn't come back
under a new title. Another idea in the same message is still parked. Between messages, the titles and the quoted
words are compared, the title a card was made with (`origin_title`) included.

A message to both seats is stored in each seat's thread, under the one id of the send. A card keeps that id
(`send`), so either copy counts as the same message, also after a card from the other copy was deleted.

## What adds cards

| Path | Result |
|---|---|
| The user saves a card or a message | `mine`. The conversation must be in the project and hold the message. If that very card is already there, it becomes `mine` and keeps its status, text and link, or comes back if it was dropped, with the title and detail it had. A model only titles a new card, and never over words the user has changed meanwhile. A message's card is still that card after a new title, given by the user or automatically. A card typed on the board only repeats another typed one. No other card with the same title stops the save |
| `park_idea` (coordinator, reviewer, worker) | `mine`, only with the user's exact words from the caller's own conversation. Otherwise it is refused, with the reason |
| Scan after a turn, or "Look for side ideas" | `mine`, from new messages the user typed. Without any, no model is asked |
| The same scan, for overlooked requests | `missed`, see below |
| "Index older conversations" | Index entries only, no cards |

The index, the ideas and the overlooked requests each keep their own place per project and conversation
(`park_scans`: `index:`, `ideas:` or `missed:`, then the project's id, `:` and the conversation's). The index and
the ideas share one model call when both are at the same place. Turning one off doesn't make it skip messages.
A scan for one project reads only what was said for it, and its prompt names only that project's index entries,
categories and cards. The plain conversation id is still kept too: it says that the index has read it at all.

A scan stops before a reply that is still being written and before a message that is still being sent, so that
its place doesn't pass them. Messages of the same millisecond are always read together. When a failed message is sent again, the place goes back to it, also when that
happens during a scan. In a long stretch
every message of the user's is read for ideas: answers are cut shorter, and what still doesn't fit waits for
the next scan.

## Overlooked requests

Only the project chat and group chats are read. What a worker still means to do is its own work. A request or
promise is considered when:

- it is between 24 hours and 14 days old. For a message that failed first, that is since it got through
  (`park_delivered`)
- the user has written something else after it got through, and got an answer to that
- nothing about it came up again since, from either side: no answer, reminder, withdrawal, "I'll do it myself" or "put it on hold"
- the conversation is quiet: nothing running, queued, half sent, waiting for approval, failed or held by a usage limit, at either seat
- the whole conversation since then fits in what the model reads

A model reads from there to the end, so a later answer counts whichever scan saw it. A finding must name the
message, quote it, name the later message where the user moved on, and be certain. Code checks each of these.
It drops the finding when an unfinished worker, one active since the request, a follow-up, an open question, a
waiting note, a question answered since or a card seems to be about the same subject.

By itself this runs at most once a day per conversation. While there is an open finding, each new message is
read, with no waiting time, also one the user sends only to the second seat or posts without starting a round.
When a later reply settles the finding, its card moves to done. That only happens to a card nobody has edited
or moved. One clause has to name what the card is about and nothing else, and say that this trouble is over or, from
the user, that they no longer want it. The reason for it counts only when the reason was asked for. Sharing words with
the card is not enough: "I fixed the quest log icon in the savegame menu" leaves "Quest log lost in savegame" open. So
do a new report of it, a request, a plan, a doubt, and calling off something else in the same sentence. When it isn't
clear, the card stays open, and the user can mark it done.

The place kept for this is a checksum of the finished messages, not the newest one. A slow or retried reply
changes it when it is finished, even when later messages were read before that.

When anything is said while the model is reading, its answer is thrown away and it reads once more. When the
call fails, the messages still count as unread. A generated summary is left out: it neither asks for, answers
nor settles anything.

## Older cards

No card is deleted, moved or reworded. A card with the name of a person on it was saved by hand, because no
other path used that name: it becomes `mine`. Cards labelled "Caught automatically", Coordinator, Reviewer,
Worker or "Thread N: …" become `legacy`, as do cards without a label. A category that is already set stays.

## Limits

- Messages from before this version have no recorded send, so they never lead to an automatic card. They are
  still read as context, and the user can save any of them. In a group chat, only those from the
  first send that is provably from the current link on count for its project (`send_routes` binds each send to its
  project). Older ones are left out of scans and the index, because it isn't known which project they were written for.
- A title in quite other words than the message is refused, and so is a quote of a single word.
- The checks on what a sentence means are English word lists. A sentence they can't place makes no card. The user
  can always save it by hand.
- What was said for one project and not indexed when its group chat moved is indexed only if the chat moves back.
- Code proves who said the words. Whether they are a side idea, or a request was really overlooked, is still a
  model's judgement.
- Whether other work covers a request is a comparison of words, set to err towards yes. Some overlooked requests
  are therefore not found.
