# Plan board

The **Plan** tab of the [Design Studio](design-studio.md) shows a project's GitHub board as four lanes, together with the
design of the game: a tree of its parts and the design docs. You ask for something, and Council fills in the rest. It needs
a GitHub repository and a GitHub project board (Projects v2) in the project's settings. It works without an import.

## What is kept where

| What | Where |
|---|---|
| Cards, their text, kind, tags and column | GitHub: issues, labels and the board's Status column |
| Why a card is where it is, cards that GitHub hasn't got yet, the activity list | Council |
| The design tree (the tree of parts) and which part a card or doc belongs to | Council |
| Design docs and their versions | Council, as the project's artifacts |

A lane is only a view of what happened. It is never a second state of a task, and it never starts, stops, reviews,
merges or releases anything.

## What Council does by itself

Until you turn it on for the project (**Council keeps this board up to date**), only this: a card that you or the
coordinator asked for is tried again when GitHub couldn't be reached. Once it is on, about once a minute:

- Work that starts without a card gets one. Only the title of the work goes to GitHub.
- A card moves when what is known about its workers changes: **In progress** when one starts, **Testing** when it waits
  for review or is in it, **Completed** when its pull request is merged, or when a Design or Writing card's
  worker is finished. A worker that only looked into something else leaves its card in Planned.
  A pull request that was closed without a merge completes nothing. A merge isn't a release.
- A move by a person stands until something new happens to the work.
- Work that ended before it was turned on stays as it is.
- When GitHub can't be reached, the card waits in Council and is tried again. A hidden mark in the issue's text prevents
  a second issue when only the answer got lost. **Don't add it** on the card gives it up.
- When GitHub refuses one card, the others go on. Activity says which one and why.
- When the project gets another GitHub board, the cards that aren't completed go there as they stand.

- A card with cards in it is completed only when all of them are. See "One request, several cards".
- Pull requests that no worker made come onto the board. See "Pull requests from elsewhere".
- The issue of a completed card is closed, and opened again when more work starts on it. That holds for issues that Council
  made, for a card with cards in it, and for those cards. An issue that somebody else wrote is left open.

A board without a column for Testing keeps those cards in its column for work in progress. Council then shows them in Testing.

The coordinator is told to plan each request as cards with a kind and tags, to pass the card's number to its workers, to
keep the tree in order and to write the design docs. Its tools are `plan_board`, `plan_feature`, `tag_card`, `design_part`
and `write_design_doc`. The assistant has the same ones for every project, and it is who you ask on the Design page. A worker has only `tag_card`, for its own card, and `write_design_doc`.
Labels that steer Council or the repository's merging (`claimed`, `cleared`, `hold`, `lane:…`) can't be set as tags.

## One request, several cards

You ask for something, and it gets a card at once, before there is any code: a pull request needs a commit first. When a
worker opens one, it hangs on that card.

- A request that is too large for one worker, or that can be built in pieces at the same time, keeps its card as the whole.
  Each piece gets a card in it, with its own worker and pull request. On GitHub these are sub-issues.
- The coordinator splits it (`plan_feature` with `under`, or `tag_card` with `under` for a card that is there already). You can
  too: open a card and use **Add a card in it**. Sub-issues that you make on GitHub count as well.
- The whole is **Planned** until something in it starts, **Testing** when all that is left is in testing, and **Completed**
  when every card in it is completed. Its own pull request, if it has one, has to be merged too. One merged piece never completes it.
- A card added later takes the whole back to In progress. A card whose issue was closed on GitHub without being completed no longer counts.
  It still counts while a worker or an open pull request is at it, unless you complete it in Council.
- Archiving a worker doesn't take its pull request off the card: the card waits until that is merged or closed.
  One that failed or was stopped, and that a later worker replaced, holds nothing up, archived or not.
- A merge that says "Closes #n" closes that issue on GitHub, also when others are still at the card or at cards in it. Council
  opens the issue again and puts the card back. An issue that a person closed stays closed.
- Council reads the board again just before it completes a card, so a sub-issue made a moment ago counts.
- A sub-issue that isn't on the board isn't counted. Families of issues that Council never had anything to do with stay as they are.

## Pull requests from elsewhere

Every two minutes or so Council also reads the pull requests that none of its workers made, such as those from a Claude chat.

- One that says "Closes #n", "Fixes #n" or "Resolves #n" belongs to that card and completes it when it is merged. One that says
  "Part of #n" belongs to it too, but its merge alone doesn't complete the card.
- Any other becomes a card itself: **In progress** as a draft, **Testing** when it is open, **Completed** when it is merged.
- The first time, only the open ones are added. What was merged before stays out of the board.
- Pull requests by bots, and from copies of the repository, are left out.

## Links from the rest of Council

The rail beside every conversation lists the cards that are worked on under their part of the design tree. A part opens
here on the design tree, "#n on the board" above a conversation opens its card, and a card's **Open its chat** goes back.
Code links in with `openPlan` in `src/lib/design/openPlan.svelte.ts`. With the Design tab off, a card opens on GitHub.

Text that isn't saved stays when a link, another view or another page takes the place of its form
(`src/lib/design/drafts.svelte.ts`). An unsaved design doc is listed first under Design docs, and an unsaved part opens
again with its form. Saving and Cancel end it, and so does closing or reloading Council.

## Design tree and docs

- Each part has a kind, a sentence on what it is for, and a place in the tree. Its bar counts the completed cards in it and
  in everything inside it. Removing a part moves what is in it up. It removes no card and no doc.
- Drag parts, cards and docs on the map or in the list, or use **Change**. The board can show a row for each part.
- Click a card to open its details beside the tree, the phases, the recent work or the activity list. **Part of** files it there. **Show on the board** goes to its lane.
- When a card is completed, its design docs are marked as to be checked, until someone saves them or says they are still right.
  While Council keeps the board up to date, the coordinator is asked to check them.
- A worker can change only design docs and what it wrote itself, not other artifacts.

## Phases

**Phases** shows the design tree as a roadmap: each phase side by side, its goals below it, and how many of its cards are completed.

- A phase is a part whose title starts with "Phase", "Milestone" or "Stage" and a number, such as "Phase 1: First playable".
  It can be anywhere in the tree. The parts inside it are its goals, and count everything inside them.
- Without such parts, the parts at the top of the tree take their place. The coordinator names them as phases when you ask for a roadmap.
- Cards outside every phase are listed below. Completed is the board's lane. The plan doesn't know which release a card is in.

## Recent work

**Recent work** lists the cards that were worked on, completed or pushed in the last minutes, from one minute to a day
(`src-tauri/src/design/plan/recent.rs`). It reads again every minute while it is open.

| Word | What it means |
| --- | --- |
| Worked on | A worker on the card wrote or used a tool in that time. A Claude web worker counts when it checks in, because Council can't read its session. Its reviewer and the workers on its parts count too |
| Completed | The card moved to Completed in that time, or its issue was closed on GitHub as completed, and it is still in Completed |
| Merged | The pull request of one of its workers was merged in that time. These are among the pushed ones too. It counts cards, and workers without a card, not pull requests: two merged pull requests on one card show as 1 |
| Pushed | A push to the branch of one of its workers, or the merge of its pull request, as GitHub lists them |

- **Unfinished, but quiet** below the list shows work that was started, was never marked done and had nothing happen in that
  time, however long ago its last sign was. Cards in Completed, archived workers and queued ones are left out.
- The line below a title is the first line of the last thing its worker said.
- **Summarize** has a model write a few plain sentences about the chosen time: what needs you, what is finished and what is still
  being worked on (`src-tauri/src/design/plan/summary.rs`). It runs only when you press it, because it uses your account. It uses
  the coordinator's account first, with Claude's small model or ChatGPT's low effort, and another account when that one is at its
  limit. It reads every open question and approval of the project, also older ones, and up to four of the last messages of each
  worker on a card: 60,000 characters at most, besides its instructions. Of an approval it reads only which tool is asked for. It runs without tools.
  The text stays until you write a new one or close Council. A model can get things wrong, so the cards stay below it.
- A merge completes a card only while **Council keeps this board up to date** is on, or when it closes the card's issue. Otherwise merged work can still be in Planned.
- Work without a card can be merged, but never completed. It is listed as **Not on the board**, and opens its worker.
- When GitHub can't be asked, the rest is still shown, with a line that says what may be missing.
- A card that someone drags to Done on GitHub itself, without closing its issue, isn't listed as completed: GitHub doesn't say when that happened.
- When Council was closed for a while, a card counts as completed when Council noticed, unless its merge is in the chosen time too.
