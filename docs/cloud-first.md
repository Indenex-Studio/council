# Cloud first

On by default. Settings → Workers → Cloud first (`cloud_first`). Code: [projects/placement.rs](../src-tauri/src/projects/placement.rs), called from `spawn_worker` in [mcp/tools.rs](../src-tauri/src/mcp/tools.rs).

**Running on this computer is a last resort.** The coordinator's new work, its reviews and its
builds and tests run in the cloud, as **Codex cloud tasks**, so they put no load on this computer.
Local worker slots are kept for work only a desktop or laptop can do: a GPU, desktop art software
and local hardware.

## How Council decides

`spawn_worker` places a worker in this order; the first rule that applies wins.

1. **`cloud=true` in the request** is always followed. **`cloud=false`** is followed only when
   cloud first is off. With cloud first on, a coordinator's `cloud=false` or `device` is placed
   by the rules below like any other request: asking for "this computer" isn't a reason to run
   here. A test or build it wanted on the user's machine (for example a headless Godot test "on
   the affected computer") runs in the cloud, and the placement tells the coordinator to ask the
   user to run it themselves if something really has to be checked on their computer. Council
   never runs local tests or builds by itself.
2. **The project's setting.** If the project runs the chosen backend's workers in the cloud by
   default (Project → Settings), that still applies, unchanged. One exception: Claude Code on the
   web can't do graphical work (`visual=true`), so with cloud first on that work goes to rule 3
   and runs on Codex cloud. It is refused, not run here, when Codex cloud can't take it or the
   request names a `model`, `effort` or `speed`, which no cloud task can honor. (Work that reaches
   rule 3 any other way has those dropped, with a note, as described there.)
3. **Cloud first** (this setting). The work goes to a Codex cloud task. Only these keep it here,
   and each is logged with its reason:
   - **A local `task_kind`:** `gpu`, `art`, `artwork`, `hardware` or `desktop` (not `local`).
   - **The title or task names something only this computer has**, matched on whole words,
     case-insensitively:
     - a GPU: *gpu, cuda, cudnn, rocm, opencl, tensorrt, nvidia, vram*;
     - artwork and desktop art software: *artwork, concept art, Blender, Gaea, Cascadeur, Tripo,
       Substance Painter/Designer, Photoshop, Krita, GIMP, Aseprite, ZBrush, Houdini, Maya,
       Unreal/Unity/Godot editor, texture painting*;
     - local software or hardware: *Xcode, iOS simulator, Android emulator, adb, USB, Bluetooth,
       serial port, webcam, microphone, gamepad, game controller, Ollama, LM Studio*.
   - **Read-only work with an explicit `start_from_branch`.** An edit worker with one goes to the cloud:
     it gets a branch of its own and is told to take in the earlier branch, at its commit, first. (A
     `device` alone isn't a reason; see rule 1.)
   - **A review of work on another computer**, which Council can't push to GitHub from here.
   - **The project isn't on GitHub** (no GitHub repo or no local repository).
   - **No Codex account is set up**, or routing policy doesn't allow a cloud launch for the work.

   Everything else goes to the cloud, including what used to stay here:
   - **Reviews and read-only work** run as read-only Codex cloud tasks (see below).
   - **Graphical work** (`visual=true`) that doesn't name a GPU or desktop app: the cloud worker
     captures screenshots or CPU renders headlessly and commits them under `.council/visuals/` on
     its branch. The coordinator shares them with `share_media` (the worker's id and the file's
     repository path; Council reads it from the pushed branch at its head), and the pick and the
     final sign-off follow ([graphical-work.md](graphical-work.md)).
   - **A `model`, `effort` or `speed` choice, or a Claude backend or account**, is dropped: a
     Codex cloud task can't honor it. The placement says so. A review asked of Claude is the
     exception: it runs on Claude's web when that can take it.
   - **A local base with commits GitHub doesn't have:** the task starts from the base on GitHub,
     and the placement says the unpushed commits aren't included. Council never pushes your base
     branch for you.
   - **Every Codex account busy** (at `cloud_overflow_limit` cloud tasks, or at a usage limit):
     the work waits in the cloud queue for an account instead of running here. Accounts with room
     come first, then the least busy.

**When usage runs low, work moves instead of waiting.** An account at a usage limit, or with 5% or
less left in its 5-hour or weekly window, gives way to one with more left: another account of the
same provider first, then the other provider, even when the request named the first one (the
worker's thread says so). A model or effort only the first provider has, a routing policy and the
independence rules for reviews still hold, so work they tie to the low account stays on it. When
every Codex account is that low and a Claude account isn't:
   - ordinary work runs as a **Claude web session**, so it stays in the cloud;
   - **reviews run as Claude web sessions** too (see [Reviews on Claude's web](#reviews-on-claudes-web));
   - **other read-only work runs here on Claude**, read-only, because Council can't read a web
     session's reply. So does a review the web can't take (critical work, a Claude model set in
     Settings, a routing policy). A review of cloud work then gets a checkout of the reviewed
     branch. Nothing that is here only for this reason builds or tests on this computer: its task
     says so, and Council refuses its `verify` calls.

If Claude is low too, the work waits in the Codex queue as before.

**When Claude refuses an account, web work skips it.** Council reads an account's usage only from work
that runs on it, so after a reset, or when a plan has ended, it can't know that an account is no good
until Claude answers a launch with error 401, 402, 403 or 429. From then on no worker, review or fresh
session starts on the web with that account (`orchestration/web_refusal.rs`, which every launch and
picker asks). Nothing was started, so a review or a fresh session goes to the next account at once. A
new worker's launch fails with the reason, and the next one gets another account. Work that still waited in
the queue for that account moves too: a worker to another Claude account, or it fails with the reason when none
can take it, and a review that Council started to another reviewer. After an hour one
launch may try the account again, and each further refusal doubles the wait, up to a day. A session that
starts, or a new sign-in to the account in Settings, ends it. The coordinator and the desktop say so
once. Messages to open sessions and work on this computer go on.

**The project's checked worker accounts come first**, for new workers, reviews and fresh sessions.
Another account of the same provider steps in only when none of the checked ones can take the work. A
second seat counts as checked for reviews. With none checked for a provider, all its accounts are equal.
The boxes choose between accounts of one provider, after the provider is chosen: a cloud review goes to an unchecked
Codex account with usage before a checked Claude account.

The reply's `placement` says where the work went and why (`cloud: cloud first`,
`cloud: cloud first (Codex is busy, so it waits in the cloud queue)`,
`local: it needs a GPU ("cuda")`, …), and the worker's thread gets a one-line note.

## Reviews in the cloud

With [autonomous handoffs](orchestration-contract.md#autonomous-handoffs) on, a finished Codex
cloud worker is reviewed by a **read-only Codex cloud task** on another Codex account (never the
author's when another exists). It fetches the pushed branch, inspects the exact commit, builds and
runs the tests in its own cloud environment, and ends its last message with
`COUNCIL_VERDICT: PASS <sha>` or `COUNCIL_VERDICT: FAIL <sha>`. A reviewer that found nothing wrong
but whose environment can't run a check the repository requires ends with `COUNCIL_VERDICT: BLOCKED
<sha>` instead. That is no verdict: the worker gets no correction, no second reviewer is started into
the same environment, and Council tells the user once what is missing. Council records a verdict with
the same checks as `record_review`: the SHA must still be the branch's head on GitHub, the
reviewer must be independent under the review policy, and an autopilot reviewer's verdict must
name the commit it was asked to review. A reviewer that ends without a verdict line is reminded
once, then replaced or escalated as before. The coordinator's own reviews (`spawn_worker` with
`review_of` and `permission_profile=read_only`, no `cloud`) run the same way.

Neither cloud CLI can enforce a read-only sandbox remotely, so a cloud reviewer is read-only by
what Council does with it: Council never reviews, publishes or merges anything from a read-only
worker's branch, and a push to the reviewed branch makes the verdict stale. Claude Code on the web
has no reliable end of turn, so read-only Claude cloud work stays unsupported, except reviews.

### Codex reviews on this computer

Long Codex cloud reviews often lose their connection, and their verdict with it. So with Settings →
Workers → "Codex reviews on this computer" (`codex_reviews_here`, on by default), Council's own reviews
have two steps ([projects/split_review.rs](../src-tauri/src/projects/split_review.rs)):

1. A **Claude web session** reviews the commit. It runs every required check in the cloud, writes and
   runs extra tests for what the change could break, and puts commands, tests and output in its report.
   A failure goes back to the author at once, and Codex isn't started.
2. Only after a pass, **Codex starts on this computer**, read-only, with that report in its task. It
   builds and tests nothing here (`verify` refuses it).

The commit needs both passes, that tester's own and one from a Codex reviewer: until then it isn't
finished or published. Another review of the same commit, such as one the coordinator started, can fail
it but never stands in for the tests. Each correction goes through
both steps again, as a recheck. The decision is recorded once per commit (`codex-after-tests`).

Codex never holds the work for good. When no permitted Codex account has enough usage, or Codex ends
twice without a verdict, the first review counts alone and the worker's thread says why. When the
tester ends without a verdict or can't run the checks, or a reviewer can't start for half an hour for
lack of a connection, the commit is reviewed the ordinary way. A reviewer still waiting in the queue is taken back when its account
runs out of usage or may no longer review the project, or when anything but a busy slot, a sign-in or a
paused project holds it for half an hour.

Reviews run in one step, as described above, when the setting, cloud first or handoffs are off, for critical
work (two reviews of its own), when the policy requires another provider or keeps one of the two off
reviews, when no Claude account can review on the web, for work on another computer, and for reviews
that the coordinator starts.

### Reviews on Claude's web

When the coordinator asks for a Claude reviewer, when every Codex account is out or nearly out of
usage, none is set up, the review policy wants another provider than Codex, or the Codex review of the
same commit lost its connection for good, a review runs as a Claude web session. Council can't read the session's
reply, so the reviewer hands its report in as one **empty commit on its own branch**: the message
holds the summary, the reviewer's `Council-Done: <thread id>` trailer and, last, the
`COUNCIL_VERDICT` line. Council reads that branch at the same pace as other web sessions. Only the
reviewer's brief has its trailer, so a commit without it is never taken for a verdict, and the
checks above still apply. The report is visible to everyone who can see the repository, and the
branch stays on GitHub. A reviewer that finishes without a verdict, or pushes nothing for three
hours, is asked once, then retired and replaced or escalated.

Work that ran on this computer is reviewed in the cloud too: Council first pushes the exact
reviewed commit to the worker's own branch on GitHub, through the same checked, isolated push
publication uses (the reserved repository only, never forced, never another branch), and pins
the reviewer to that commit. A push is a GitHub write, so Council only does it by itself when
"Ask before changing GitHub" (`github_confirm_writes`) is off (the default since settings
version 2, which turns it off once on older installs; turning it on again is kept); otherwise
the review stays local.

A review runs on this computer only when the cloud can't do it, and Council logs why
(`local-review` in the worker's handoff history): cloud first is off, the work is on another
computer, GitHub writes need your confirmation, the push was refused (the branch on GitHub moved elsewhere), the review policy requires
a provider other than Codex (`cross_provider_review = "require"`), no Codex account is set up, or
Codex has almost no usage left; the last three only when a Claude web session can't take the review
and a Claude account has usage.

## Builds and tests

Cloud workers and cloud reviewers build and test in their own cloud environments. With cloud first
on, the coordinator's `verify` calls for a project on GitHub are refused with a pointer to start a
cloud worker or reviewer instead. Workers and reviewers that had to run on this computer still use
`verify`, which builds in Council's clean local copy, unless only a lack of Codex usage put them
here: theirs is refused, and they name the checks nobody has run.

## Why Codex cloud

Codex cloud tasks report when a turn ends, so autonomous handoffs review and complete them by
themselves. Claude Code on the web has no end-of-turn signal, so Council picks it by itself only when Codex is
almost out of usage; it is also used when the project's Claude cloud setting is on or a request says
`backend=claude, cloud=true`. Those workers mark their finished commit with a
`Council-Done: <thread id>` trailer (or go quiet long enough), and are then reviewed and completed
like Codex cloud work (see the orchestration contract).

## What doesn't change

- Work already queued or running stays where it is.
- Work the user starts from New thread follows the project's settings as before.
- The owner's explicit single-use local review (`review_host`) stays local by design.
- [Cloud overflow](cloud-overflow.md) stays opt-in. It moves waiting local work when every local
  slot is busy, and leaves work that needs this computer (the same rules) where it is.

## Local workers

When work does run here, the worker gets what a terminal on this computer has. Council is
usually started from the desktop, so it misses what shell startup files add: local workers get
the PATH entries and `DOTNET_ROOT` from the user's login shell (read once, at most 3 seconds),
and `~/.dotnet` when the .NET SDK is installed there. Without them Godot mono can't load
hostfxr. Council's own PATH order is kept; entries are only added. Code:
[user_env.rs](../src-tauri/src/user_env.rs).

Each local launch also gets a random `COUNCIL_WORKER_RUN` id that everything it starts
inherits. When the worker stops, is retired after idling, or Council quits, Council ends its
process group and every process of this user whose starting environment holds exactly that id,
including ones that left the group (`timeout`, `setsid`, tool shells). Nothing else is matched.
A long-lived program the worker starts (a build server, an ssh ControlMaster, or a browser
that wasn't already open) ends with it too, so local workers' .NET builds don't start shared
MSBuild or compiler servers (`MSBUILDDISABLENODEREUSE=1`, `DOTNET_CLI_USE_MSBUILD_SERVER=0`,
`UseSharedCompilation=false`). Code: [projects/lifecycle.rs](../src-tauri/src/projects/lifecycle.rs)
(Linux 5.3 or later, for pidfd).
