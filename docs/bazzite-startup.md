# Why Council didn't start on Bazzite KDE, and what to do

An investigation for v0.1.69 at `afa015e`. It changes no code: everything recommended here waits for the
user's approval. It was done in a cloud container from upstream source and stand-ins. Nothing on the user's
computer was read or changed, and no real container, journal or desktop was used.

## In short

| Question | Answer | Confidence |
|---|---|---|
| Why did `podman start` fail with 125? | Podman worked in an **unmounted** container folder. Its own code trusts an old "already mounted" record when a container is `Stopped` but not cleaned up. | High that the folder was unmounted or lost its mount. Medium that the old record is why. What caused that state is unknown. |
| Is the container damaged? | Unlikely. The code repairs a missing `/etc/passwd` and a missing `/etc`, and the next start worked. | High |
| Why did the later start hang? | Distrobox waits, without a limit, for one log line. If that line never reaches it, it waits for as long as the container runs. | High (reproduced) |
| Why didn't the line arrive? | journald's rate limit fits: all of a user's services **share** one allowance per group of levels, so a program busy at the same levels can use it up. | Medium. The mechanism is proven, not that it dropped this line. |
| Is Council's own logging to blame? | No sign of it. It repeats some lines, but orders of magnitude below the limit. | High for the lines Council writes itself |
| Should Council become a native Bazzite app? | Not now. Both faults would remain for the workers' container. | High |

**When it hangs, open Council again from the menu.** The container is running by then, and Distrobox skips the
wait for a running container. Nothing needs to be stopped, reset, removed or recreated.

**Recommended next, for approval:** a small launcher on the host that puts a limit on both steps ([below](#what-to-fix)).

## What was compared

The installed Podman, systemd and Distrobox versions aren't known here, so two versions of each were read where
possible. The findings below are the same in both.

| Program | Source read | Where from |
|---|---|---|
| Podman | 5.8.11, 6.2.1 | Go module proxy |
| containers/storage, containers/common | 1.62.3, 0.67.3 (what Podman 5.8.11 uses) | Go module proxy |
| systemd | 257.13, 263 | Debian source |
| conmon | 2.1.13 | Debian source |
| Distrobox | 1.8.1.2, 1.8.2.5 | Debian source |

The reported `distrobox-enter` lines 701–764 match 1.8.2.5 (the start block is at 701–764). The reported
`distrobox-init` line 2706 is line 2694 there, so the installed copy is a nearby version, not this exact one.

## 1. The failed start

Reported: exit 125, creating a temporary passwd file, `merged/etc/passwd` ENOENT. A later start worked.

### What the error says

- Podman opens that file with `O_CREATE` (`libpod/container_internal_common.go:2876`). A missing `passwd` would be
  created. ENOENT therefore means that the folder **`merged/etc`** wasn't there.
- Podman only gets this far when it finds no entry for the user. It treats a missing file as "no entry"
  (`pkg/lookup/lookup.go:127`). Distrobox had already added the user in an earlier start, so finding no
  entry also fits an empty folder.
- After every fresh mount Podman creates `/etc` if it is missing (`container_internal.go:1847`). A fresh mount of
  even a damaged container would have had `/etc` at this point, or failed earlier with another message.

So Podman either skipped the mount or lost it moments later.

### How Podman can skip the mount

`mountStorage` (`container_internal.go:1712`) begins like this, in 5.8.11 and 6.2.1:

```go
if c.state.Mounted {
	mounted := true
	if c.ensureState(define.ContainerStateExited) {
		mounted, _ = mount.Mounted(c.state.Mountpoint)
	}
	if mounted {
		return c.state.Mountpoint, nil
	}
}
```

It checks the real mount only in the state `Exited`. `Stopped` means that the process ended but its cleanup didn't
finish, and there the record is trusted. The sequence that fits everything reported:

1. The container's process ends. Podman notes `Stopped`, still "mounted", and the cleanup doesn't finish.
2. The mount disappears. Rootless mounts live in a mount namespace that ends with the processes holding it.
3. `podman start` trusts the record, finds an empty `merged`, and fails with this error.
4. The failed start cleans up after itself (`:842`) and clears the record (`:2128`).
5. The next start mounts normally and works.

Steps 3 and the state check were run with Podman's own code ([fixture](bazzite-startup/podman_fixture_test.go)).
Steps 4 and 5 are read from the source, not run. Steps 1 and 2 are inferred.

That **both** containers stopped at about the same time points to something they shared, such as the end of a session
or of Podman's namespace, rather than to damage in one of them. It doesn't show which. A reboot in between
doesn't fit: Podman clears these records after one (`:619`).

### The explanations compared

| Explanation | Fits the error | Fits "worked later" | Verdict |
|---|---|---|---|
| Old mount record trusted | Yes, reproduced | Yes, the failure clears it | Best fit |
| Another Podman command removes the mount during the start, such as a late cleanup from the stop 13 minutes earlier | – | – | Ruled out: it waits for the container's lock |
| Something outside Podman removes the mount during the start | Yes | Yes | Not excluded, but nothing points to it |
| `passwd` missing in the overlay | No, Podman creates it | – | Ruled out for these versions |
| `/etc` missing or hidden in the overlay | No, Podman creates it | No, it would still be missing | Ruled out for these versions |
| Missing lower layer, damaged storage or disk | No, the mount itself would fail | No, unless something repaired it | Unlikely. Not checked on the disk |

The lock: a start holds it from beginning to end (`startNoPodLock`), and `podman container cleanup`
(`Cleanup`) and `podman unmount` (`Unmount`) take the same one, so they run before or after it, never
during it. `podman unmount` also refuses to remove a container's last mount. A cleanup that ran *before* the start would
have left the container `Exited`, and Podman would have mounted it again.

So nothing here justifies a reset, prune, `podman system migrate`, or recreating the container. Each could destroy
the evidence, and some the user's work.

### What would settle it

Read-only, run by the user, and only if it happens again **before** starting anything:

```
podman ps -a --format "{{.Names}} {{.State}}"
podman inspect --type container --format "{{.State.Status}}" claude
```

`stopped` supports the old record. `exited` speaks against it. For the past failure, `podman events --since …
--until … --filter container=claude` showing `died` without a later `cleanup` supports it. Missing events
prove little, because Podman's events go through the same journal that may have dropped lines.

## 2. The endless "Starting container…"

### Distrobox waits without a limit

For a container that isn't running, `distrobox-enter` starts it and then reads `podman logs --since … -f` until a line
begins with `container_setup_done`. It checks whether the container still runs only when `podman logs` ends, and
that normally doesn't happen while the container runs. `distrobox-init` prints the line once, just before its keepalive
loop. Because it runs with `--verbose`, the shell first logs its own trace of that step as a separate line,
`+ printf 'container_setup_done\n'` (without the quotes in dash). `distrobox-enter` ignores lines that begin with `+`, so the
trace doesn't count.

Running the real script against a stand-in `podman`, in bash and in dash ([fixture](bazzite-startup/enter_fixture.py)):

| Case | Result, both versions |
|---|---|
| The line arrives | Enters |
| The line doesn't arrive, the container runs | Still waiting when the test stopped it after 5 s; the source has no limit |
| Only the shell's trace of the line arrives | The same |
| `podman logs` ends early. The next one shows the line and keeps running | Reads the log again and enters |
| The same, but the one that shows the line ends as well | **A race: enters or exits with 1** (below) |
| `podman start` fails with 125 | Exits with 125 at once, no second try |
| The container already runs | Enters without reading the log |

The app-menu entry has `Terminal=false`, so none of these failures shows the user anything.

The race: after reading the line, the script runs `kill` on its `podman logs` (line 758) under `set -o errexit`. If that process
has already ended and the shell has noticed, `kill` fails and the script exits with 1 without entering, although the container is
ready. If it still runs, the script enters. The fixture forces each outcome. With `|| :` after the `kill`, the
case that exited with 1 entered every time as well. A following `podman logs` normally runs as long as the container, so this needs it to fail or end right
then. It isn't the reported hang, and opening Council again gets past it.

### A stored line can still be skipped

When `podman logs` ends early, `distrobox-enter` reads again from the same start time. That finds a line only if Podman hands
it on. Being in the journal isn't enough. Podman's log reader (`container_log_linux.go`, 5.8.11) keeps an entry only if all
of these hold:

| Check | Line | Compared with |
|---|---|---|
| Time | 109, 169 | Not before `--since`. This is when *journald received* the line ([`__REALTIME_TIMESTAMP`](https://www.freedesktop.org/software/systemd/man/latest/systemd.journal-fields.html)), by the wall clock |
| Container | 93 | `CONTAINER_ID_FULL` is the full id of this container. The name isn't looked at |
| User | 60 | `_UID` is the user running Podman, as journald saw the sender |

`distrobox-enter` takes the start time once, just before `podman start`, rounded down to the second (line 707), and uses it for
every read. So these stored lines don't count:

- **From an earlier start.** Rightly skipped. Finding *some* `container_setup_done` in the journal proves nothing about this start.
- **From this start, but dated earlier**, because the clock was set back in between. The wait is then as endless as for a lost line.
- **From another container** that had the same name, for example before it was recreated.
- **With another `_UID`.** Not expected here, since the same user starts and reads.

Podman's own reader, given five made-up entries, handed on only the two that pass all three checks
([fixture](bazzite-startup/podman_log_fixture_test.go)).

So the wait never ends when the line was **not stored** or was **stored but skipped**. The report says the line was absent. Whether
that came from `podman logs` or from the journal itself decides which of the two it is, and isn't known here.

### journald's limit is shared by the whole user session

The manual says the limit applies "per-service, so that two services which log do not interfere with each
other's limits" ([journald.conf](https://www.freedesktop.org/software/systemd/man/latest/journald.conf.html)). That doesn't hold
between a user's own services:

- journald counts per *system* unit (`journald-manager.c:1297`, `journald-context.c:318`), and every user
  service and Podman's `libpod-conmon-….scope` is inside `user@1000.service`. systemd's own test expects that
  name for `…/user@1000.service/server.service` (`test-cgroup-util.c:62`).
- The default is 10,000 lines in 30 s, times 4 with 4 GB free and up to about 6 with more. Past that, everything in
  the same pool (next point) is dropped until the 30 s are over.
- Each unit has **five pools**, not one per level (`journald-rate-limit.c:14`, the same in both versions):

  | Pool | Levels |
  |---|---|
  | 1 | EMERG, ALERT, CRIT |
  | 2 | ERR |
  | 3 | WARNING |
  | 4 | **NOTICE and INFO** |
  | 5 | DEBUG |

- conmon writes a container's stdout as INFO (`ctr_logging.c:268`), so the line is in pool 4. `distrobox-init` sends its stderr
  the same way (`exec 2>&1`, line 31). Only a program that logs at NOTICE or INFO can crowd it out. INFO is systemd's default
  for a service's plain output ([`SyslogLevel=`](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)). A flood of errors,
  warnings or debug lines can't.

With systemd's own functions ([fixture](bazzite-startup/journald_fixture.c)): a noisy user service and conmon count under
the same `user@1000.service`. After 100,000 noisy INFO lines, of which 40,000 are kept, a container line at NOTICE or INFO is
dropped, and one at ERR, WARNING or DEBUG is kept.

So an unrelated program that is busy at NOTICE or INFO **can** remove the line. At which level the one seen here logs isn't
known. Two things could have filled the allowance:

- **The busy program** seen in the user service journal.
- **`distrobox-init` itself.** It always runs with `--verbose` (`distrobox-create:994`), which logs every shell step.
  Distrobox's authors merged a fix for this same hang in October 2026: about 18,900 lines with `--nvidia`, 2,800
  without ([#1589](https://github.com/89luca89/distrobox/issues/1589), [#2219](https://github.com/89luca89/distrobox/pull/2219),
  [#2226](https://github.com/89luca89/distrobox/pull/2226)). Those are the reporters' numbers. Its last line is the one that gets
  dropped. The 1.8.2.5 source doesn't have the fix. Whether the installed copy does, or the container uses `--nvidia`, isn't known here.

The two add up, so one doesn't rule out the other.

### Other ways the line doesn't arrive

| Cause | How to tell | Judgement |
|---|---|---|
| Rate limit | Not stored, and suppression at that moment (see below) | Best fit so far, not proven |
| The line was never printed | The keepalive loop comes after it | Ruled out, if keepalive was really seen |
| Clock set back after the start | Line stored, but dated before the start | Unlikely. Fits only if "absent" came from `podman logs` |
| Container recreated under the same name, or another `_UID` | Line stored with another id or user | Unlikely, same condition |
| journald restarted, or conmon's write failed | journald restart, or a `write_journald failed` warning | Possible |
| Old journal files removed to save space | Journal begins after the start | Unlikely within seconds |
| Low `MaxLevelStore`, or `Storage=none` | Container lines never appear at all | Ruled out if other lines of that start exist |
| Log kept elsewhere (`k8s-file`, `none`) | `podman inspect --format "{{.HostConfig.LogConfig.Type}}"` | Check first: then journald isn't involved |
| Two `distrobox enter` at once | Both use one FIFO, and each deletes it | A separate way to hang (from the source, not run). It doesn't explain an absent line |

### What would settle it

Read-only, run by the user. First, was the line stored? Search the whole boot (`-b`, or `-b -1` for the one before), without `--since`: that
would hide a line with a wrong time, just as Podman does.

```
podman inspect --type container --format "{{.Id}} {{.State.StartedAt}} {{.HostConfig.LogConfig.Type}}" claude
journalctl -b -o json --output-fields=MESSAGE,CONTAINER_ID_FULL,_UID MESSAGE=container_setup_done CONTAINER_NAME=claude
```

`MESSAGE=` matches the whole line. Don't search with `-g container_setup_done`: it also finds the shell's trace, so a lost line would
look stored ([fixture](bazzite-startup/marker_query_fixture.py), with real traces from bash and dash).

| Result | Meaning |
|---|---|
| A line from this start with this id and user, received after the start | Podman should have handed it on. The line wasn't dropped |
| A line from this start with an earlier time, another id or another user | Stored but skipped. The line wasn't dropped |
| Only lines from other starts, or none | Not stored, or removed since. Go on below |

If it wasn't stored, the trace is worth a look by itself:

```
journalctl -b -o json --output-fields=MESSAGE,CONTAINER_ID_FULL,_UID -g "^\+ printf .?container_setup_done" CONTAINER_NAME=claude
```

A trace from this start **without** the line means that the container reached that step and the line itself wasn't stored. The trace is written just
before it, at the same level, so the limit can fall exactly between the two. No trace either says only that the loss began earlier.

Then, was anything suppressed at that moment?

```
journalctl -b -o json --output-fields=MESSAGE,N_DROPPED MESSAGE_ID=a596d6fe7bfa4994828e72309e95d61e
```

What that can show is limited (`journald-manager.c:1291–1311`):

- It gives a count for `user@1000.service`. It names neither the pool, nor the programs, nor the lines that were dropped. An `OBJECT_PID` in it
  is the sender of the *next* line that got through, not of a dropped one.
- It is written only with the first line in that pool after the 30 s. It comes late, and not at all if nothing follows.

| Evidence | Strength |
|---|---|
| A suppression notice around that time | Suppression happened. It may have been another pool or other lines |
| Also: line not stored, and this start's other lines (its trace included) break off within the 30 s before the notice, while the container reached keepalive | Strong circumstantial evidence that the line was dropped |
| Also: the busy program logged at NOTICE or INFO | Stronger still, and shows who used up the pool |
| No notice | Doesn't rule it out |
| **Proof** | Not possible afterwards: journald keeps no record of what it dropped |

Only yes or no, times and counts are needed, no other log text.

### Changes that look right but aren't

- `LogRateLimitBurst=` on the noisy *user* service: journald reads the limit of `user@1000.service`, so it has no effect.
- A higher global limit works, but changes the system for one program and only moves the threshold.
- `log_driver="k8s-file"` in `containers.conf` applies to new containers only. The existing one would have to be recreated.

## 3. Council's own log lines

Council writes 100 or so different `eprintln!` lines and has no logging library. Started from the menu, they go through
`podman exec` to the desktop and from there probably to the journal, in the same bucket. After an update restarts
Council, that copy's output goes to `/dev/null` (`updater.rs:149`), so it logs nothing.

The heartbeat runs every 30 s (`heartbeat.rs:43`). From the source, not measured in a running Council:

| Lines | Repeats | Now limited? |
|---|---|---|
| Handoff "waits for a free worker slot" / "skipped" (`autopilot.rs:1237`, `:1239`) | Each pass per waiting thread, twice when `run_held` tries it first, and at each slot release | No |
| Reviewer "waits: its worker's head can't be read" (`autopilot.rs:2302`) | Each pass per reviewer | No |
| "cloud overflow skipped" (`overflow.rs:188`) | Each queue pass per waiting worker | No |
| "local review held…" (`queue.rs:283`), context limit (`queue.rs:295`) | Each queue pass; the second once per pass | Barely |
| Player reports "couldn't tell / start" (`player_reports.rs:164`, `:167`) | Each pass per project | No |
| Stored usage unreadable (`orchestration/routing.rs:166`) | Each time an account is considered | No |
| "couldn't start opening pull requests" (`auto_publish.rs:209`) | Each pass | No |
| Coordinator can't take notes / takes them again (`coordinator.rs:527`, `:552`) | On change | **Yes, the model to copy** |
| Dispatch health (`queue_health.rs:278`) | On change | **Yes** |
| Clearing, publishing, merge robot, web sessions | At their own slower pace | Yes |

At two lines per waiting thread and pass, it takes 5,000 waiting threads to reach even the smallest limit of 10,000
lines in 30 s. Council didn't cause this, and quieter logging won't fix it. Output of WebKit and of
other programs Council's window loads isn't covered by this count.

### Recommended limit

Worth doing for readable logs, at low priority, as a change of its own:

- One helper in place of the unlimited lines above, keyed by **place and subject** (`handoff`, thread 12), not by text.
  Error texts carry times and request numbers, so comparing text alone would let everything through.
- Print the first time and when the *kind* of reason changes. While it lasts, print once an hour with the number
  held back: `still waiting for a free worker slot (118 times in 60 min)`.
- Print once when it is over, as `reached` does for coordinators. Without that, a log can't show that a problem ended.
- Hold at most 512 keys, forget the oldest, and print its count when it goes.
- **Never** hold back lifecycle lines: starts, restarts, stops, failures to save a state, database and backup trouble,
  the socket, the connection coming back, a moved or replaced session.
- Test it with a clock passed in: 1,000 repeats give 1 line plus the hourly ones, a new reason prints at once, two threads
  don't hide each other, and a lifecycle line repeated 10 times prints 10 times.

## 4. A native Bazzite app?

Compared: today's app inside the container (A), a small launcher on the host for it (B), and the window native on
Bazzite with the workers in the container (C).

| | A. Today | B. Host launcher | C. Native window, container workers |
|---|---|---|---|
| Failed container start | Silent | Shown, one retry | Window opens, but workers, `git` and `gh` still fail |
| Lost line | Silent, endless | Limited, then enters | Same fault at the first worker, unless B's logic is built in |
| WebKitGTK | The container's, tested | Same | The host's. Council needs `webkit2gtk-4.1`; whether Bazzite KDE includes it isn't confirmed. It then changes with each system update |
| Display and sound | Passed in by Distrobox, works today | Same | Direct. Simpler for NVIDIA, but fonts, microphone and video need testing again |
| Permissions | Container user, home shared | Same | Full host user for the window. Workers must be kept from starting on the host by accident |
| Worker control | Direct child processes | Same | Through `podman exec`. Stopping that client doesn't stop the CLI inside, so stop, crash recovery, `kill_on_drop` and process groups need redoing |
| Council's tools (`council mcp`) | Same binary and socket | Same | Socket folder is shared, but the binary must run in both systems |
| Updater | Replaces one file in the home folder, restarts itself | Unchanged for the app. The launcher is a second file to keep current | Works for the binary, but one update must suit two sets of libraries |
| Remote, `tailscale`, `cloudflared` | Through `distrobox-host-exec` | Same | Direct |
| Rollback | – | Restore the old menu entry | Old and new must not share a database after a schema change. Needs a tested way back |
| Size | – | Small | Large, touches every process Council starts |

Other forms of C:

- **Layering WebKitGTK** with `rpm-ostree`: Bazzite calls layering a
  [last resort](https://docs.bazzite.gg/Installing_and_Managing_Software/rpm-ostree/) that can block system updates.
- **AppImage**: already tried. Its text libraries hang on Bazzite (`.github/workflows/release.yml`).
- **Flatpak**: brings its own WebKitGTK, but Council would need permission to run anything on the host, which removes most of the
  sandbox, and its updater would have to go.

**Recommendation: B, and not C now.** C's one real gain is a window that can explain what is wrong, and B gives most of
that. If C is wanted later, first try it without shipping it: open the window on a test Bazzite with
its own data folder; run one worker over `podman exec` with argument lists; prove stop, crash and update; and go
back to the old version. `council node` (`node.rs`) already starts programs from a JSON request without a shell and
is the natural base. Ask for a decision again after that.

## What to fix

In this order. None of it is done.

1. **A host launcher with limits** (justified, needs approval). It replaces `distrobox enter` as the menu entry's
   command, runs programs with argument lists only, and never stops, removes or resets anything:
   - Container running: enter at once, as today.
   - Not running: `podman start`. If that fails, wait two seconds and try **once** more, only if the container still isn't running.
     Then show Podman's message in a desktop notification and quit.
   - Started: wait for the line for at most 60 s. If the container still runs then, enter anyway and note it. The line only says
     that set-up is done, so entering early can in theory meet an unfinished one. Hence the long wait, and only for a
     container that was set up before. A first set-up keeps Distrobox's own wait.
   - Hold a lock, so a second click doesn't start a second attempt.
   - `scripts/install.sh` keeps the old menu entry beside it. Going back is restoring that one file.
   - Test with stand-ins for `podman`, like the fixture here, and once by the user on Bazzite.
2. **Quieten the busy program** at its source, if it turns out to log at NOTICE or INFO. Then everything in the session loses lines at those levels, not only
   Council's container. Which program it is, and how, is the user's decision.
3. **Update Distrobox** with Bazzite's normal updates, for the reduced start-up log. It doesn't add a limit to the wait.
4. **Report upstream**, if the user wants to: to Podman, that `Stopped` trusts the mount record; to Distrobox, that the wait has no
   limit. No earlier report of the first was found in one search.
5. **Council's repeated lines**, as in section 3.

## Limits of this investigation

- Whether the line was dropped, or stored and skipped, is open. That the container reached keepalive and other lines were suppressed doesn't prove the first.
- The user's versions, settings, logs and storage weren't seen. "Proven" means in the versions above.
- No real container was started, so the full fail-then-work sequence wasn't reproduced end to end.
- What ended both containers and what the busy program is stay open.
- Sources came from the Go module proxy and Debian, not from GitHub. Distrobox's reports were read as web pages, without their diffs.
- Option C was judged from Council's code, not tried on Bazzite.
