# Graphical work

Tests can't tell whether rain looks good. So anything the user judges by looking at it goes another way than
other work, and Council enforces the order (`projects/looks.rs`). It happens by itself: nobody has to word
the request in a special way.

1. **The user's own words.** `spawn_worker` needs `visual` for work like this, and `user_words` with it: the user's
   messages, word for word. Council looks them up and refuses a quote the user never wrote. The worker and its reviewer
   get them, and the worker may replace the old approach. When the task sounds like it is about looks and nobody said
   whether it is, nothing starts until the coordinator does. A request that the assistant passes on carries them too, with the
   same check, because the coordinator can't read the assistant's chat.
2. **A few looks.** The worker finds the fault, then makes at least three really different looks in a quick demo under
   `.council/looks/`, apart from the real project. Council refuses to ask the user while the branch
   changes anything else, apart from files that the branch it started from had changed. Each look needs a still picture, and may have a video too.
3. **The pick.** `request_look_pick` shows the looks on a card. The user picks one, and can write what should be
   different about it, or picks none and says why. Their words go to the worker as they wrote them, added to the
   coordinator's next message if it asked. Until the pick there is no review and no sign-off. Nobody waits in a turn
   for it, and the files the worker was given stay free for other workers.
4. **The comparison.** The worker takes pictures of the real project, before and after, and says what the look costs.
   Without them no review starts. The reviewer gets the user's words, the picked look and the real pictures, opens them, and
   fails the work when the complaint can still be seen or the result doesn't look like the pick.
5. **The sign-off** of the finished result by the user, on its exact commit, as before.

A **lead** can't look after work like this, because nobody picks a look in its chat. It hands it back to the coordinator.
A player's report about looks goes the same way, unless the coordinator calls it a small tweak when it sorts the report.

**Small tweaks** skip steps 2 and 3: the user named the exact change or asked for no looks. The coordinator has to
say why (`small_tweak`), and **New thread** has a checkbox for it.

What was picked is read from the answered card (`decisions.looks`), so it can't disagree with the card. A worker started
with `start_from_branch` from another graphical worker's branch keeps its pick while it is about the same words. Another complaint
needs its own. Graphical workers that began before this have no row in `worker_looks` and finish the older way: a concept, then a sign-off.

What Council can't do: judge the pictures itself, or tell that a task about a cause ("the rain's angle") should
have been about the result ("the rain looks bad"). The user's words in front of the worker and the reviewer are there for that.
