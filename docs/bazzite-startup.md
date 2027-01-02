# Why Council didn't start on Bazzite KDE, and what to do

An investigation for v0.1.69 at `afa015e`. It changes no code: everything recommended here waits for the
user's approval. It was done in a cloud container from upstream source and stand-ins. Nothing on the user's
computer was read or changed, and no real container, journal or desktop was used.

## In short

| Question | Answer | Confidence |
|---|---|---|
| Why did `podman start` fail with 125? | Not established. Podman couldn't open or create `passwd` in the container's `merged` folder. A plausible reason is an old "already mounted" record that Podman trusts for a container that is `Stopped` but not cleaned up. The same error also comes from an overlay that **is** mounted but lacks a part. | Low to medium for the old record: a hypothesis. That Podman trusts such a record is shown in its code, not that there was one. |
| Is the container damaged? | Lasting damage is unlikely, because the next start worked. A passing fault in its storage isn't excluded. | Medium |
| Why did the later start hang? | Distrobox waits, without a limit, for one log line. If that line never reaches it, it waits for as long as the container runs. | High (reproduced) |
| Why didn't the line arrive? | journald's rate limit fits: all of a user's services **share** one allowance per group of levels, so programs logging at the same levels can use it up together. | Medium. The mechanism is shown, not that it dropped this line, nor who used the allowance up. |
| Is Council's own logging to blame? | Unlikely to fill the allowance alone. Its own repeated lines come to far less than the *default* limit, but they count towards the same allowance. | Medium. Counted in the source, not measured; the user's limit isn't known |
| Should Council become a native Bazzite app? | Not now. Both faults would remain for the workers' container. | High |

**When it hangs, open Council again from the menu.** The container is running by then, and Distrobox skips the
wait for a running container. Nothing needs to be stopped, reset, removed or recreated.

**Recommended next, for approval:** a small launcher on the host that puts a limit on both steps ([below](#what-to-fix)).

What this rests on:

| Kind | What |
|---|---|
| **Reported** | The error 125 with its path, the later start that worked, the missing line, keepalive reached, a busy program in the user service journal, both containers stopped about 13 minutes earlier, two line numbers |
| **Shown** in source or fixtures | What Podman, journald and Distrobox do *in a given state* |
| **Hypotheses** | That Podman held an old mount record. That the rate limit dropped the line. That the busy program used up the allowance |

## What was compared

The installed Podman, systemd and Distrobox versions aren't known here, so two or more versions of each were read where
possible. The findings below are the same in all of them, unless it says otherwise.

| Program | Source read | Where from |
|---|---|---|
| Podman | 5.8.11, 6.2.1 | Go module proxy |
| containers/storage, containers/common | 1.62.3, 0.67.3 (what Podman 5.8.11 uses) | Go module proxy |
| systemd | 257.13, 263 | Debian source |
| conmon | 2.1.13 | Debian source |
| Distrobox | 1.8.1.2, 1.8.2.5 | Debian source |
| Distrobox | 1.8.2.6 | Fedora's source archive, checksum matches Fedora's package |

**The installed Distrobox very likely has the upstream fix for this kind of hang.** The reported lines match 1.8.2.6 exactly:

| | 1.8.2.5 | 1.8.2.6 | Reported |
|---|---|---|---|
| `distrobox-enter`, start block | 701–764 | 701–764 (the file is identical) | 701–764 |
| `distrobox-init`, `container_setup_done` | 2694 | **2706** | 2706 |

The 12 lines between them are that fix, [#2226](https://github.com/89luca89/distrobox/pull/2226) (merged on 14 October 2026 for the
1.8 branch, first in 1.8.2.6; [#2219](https://github.com/89luca89/distrobox/pull/2219) is the same for version 2). They turn off the shell's
trace while the NVIDIA files are set up. An older version with the same patch would have the same lines. Line numbers don't
prove what ran at the time, if the system was updated in between. What the fix changes is [below](#the-upstream-fix).

## 1. The failed start

Reported: exit 125, creating a temporary passwd file, `merged/etc/passwd` ENOENT. A later start worked.

### What the error says

- Podman opens that file with `O_CREATE` (`libpod/container_internal_common.go:2876`). In a sound, mounted overlay a missing `passwd`
  is simply created, so a missing `passwd` alone isn't the cause.
- ENOENT with `O_CREATE` means that the file's folder can't be reached **or** that nothing can be created in it. It doesn't say
  whether the overlay was mounted. On small overlays made for this ([fixture](bazzite-startup/overlay_fixture.py)):

  | Overlay | Still mounted | `passwd` readable | Opened as Podman does |
  |---|---|---|---|
  | Intact | Yes | Yes | Works |
  | `passwd` deleted | Yes | No | Works, creates it |
  | `/etc` deleted in the container | Yes | No | **ENOENT** |
  | Files of the lower layer gone | Yes | No | **ENOENT** |
  | Upper or work folder gone | Yes | Yes | **ENOENT** |
  | Unmounted | No | No | **ENOENT** |

  That was the kernel's overlay. `fuse-overlayfs` wasn't tried.
- Podman only opens the file for writing when it finds no entry for the user, and treats a missing file as "no entry"
  (`pkg/lookup/lookup.go:127`). Distrobox had probably added the user in an earlier start. If so, `passwd` wasn't readable either,
  which speaks against the "upper or work folder" row but not against the others.
- After every **fresh** mount Podman creates `/etc` if it is missing (`container_internal.go:1847`), or fails with another message.
  So Podman probably didn't mount afresh in this start, or something changed right after it did.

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

It checks the real mount only in the state `Exited`. `Stopped` means that the process ended but the
container wasn't yet removed from the runtime. There the record is trusted, and `/etc` isn't created. One sequence that fits everything reported:

1. The container's process ends. Podman notes `Stopped`, still "mounted", and the cleanup doesn't finish.
2. The mount disappears, or this Podman runs in another mount namespace and can't see it. Rootless mounts live in a namespace of their own.
3. `podman start` trusts the record, finds an empty `merged`, and fails with this error.
4. The failed start cleans up after itself (`:842`) and clears the record (`:2128`), so the evidence is gone.
5. The next start mounts normally and works.

| Step | Basis |
|---|---|
| 1, 2 | **Assumed.** Nothing reported shows the state, the record or the mount at that time |
| 3 | Run with Podman's own code, both versions, on a made-up container in that state ([fixture](bazzite-startup/podman_fixture_test.go), run by [this script](bazzite-startup/podman_fixtures.py)) |
| 4, 5 | Read from the source, not run |

So the fixture shows what Podman does *if* the record is old, not that it was.

That **both** containers stopped at about the same time points to something they shared, such as the end of a session
or of Podman's namespace. It doesn't show which. A reboot in between doesn't fit: Podman clears these records after one (`:619`).

### The explanations compared

| Explanation | Fits the error | Fits "worked later" | Verdict |
|---|---|---|---|
| Old mount record trusted, nothing mounted or visible there | Yes, if that state is assumed | Yes, the failure clears it | Plausible, the best fit so far. Not established |
| Old mount record trusted, still mounted, but `/etc` or lower files missing | Yes | For `/etc`: yes, a fresh mount creates it, though an almost empty `/etc` should have shown in the container. For lower files: only if they came back | Not excluded. Nothing reported points to it |
| Upper or work folder missing | Yes, if the user wasn't in `passwd` | Only if something recreated it | Unlikely |
| Another Podman command removes the mount during the start, such as a late cleanup from the stop 13 minutes earlier | – | – | Ruled out by the source: it waits for the container's lock |
| Something outside Podman removes the mount during the start | Yes | Yes | Not excluded, but nothing points to it |
| Only `passwd` missing in the overlay | No, Podman creates it | – | Ruled out for these versions |
| Lasting damage to storage or disk | Some forms | No, unless something repaired it | Unlikely. Not checked on the disk |

The lock: a start holds it from beginning to end (`startNoPodLock`), and `podman container cleanup`
(`Cleanup`) and `podman unmount` (`Unmount`) take the same one, so they run before or after it, never
during it. `podman unmount` also refuses to remove a container's last mount. A cleanup that ran to its storage step *before* the start would
have cleared the record, and Podman would have mounted the container again, whichever state it was left in.

Nothing here justifies a reset, prune, `podman system migrate`, or recreating the container. Each could destroy
the evidence, and some the user's work.

### What can still be found out

Podman's record is its internal flag `Mounted`. The commands below don't show it. `podman inspect` (`MergedDir`) and `podman mount` read a
different count, kept by the storage library (`libpod/driver/driver.go`, `libpod/container.go:839`). So whether Podman held an old
record can only be inferred.

**The state `Stopped` doesn't imply the flag.** The cleanup first removes the container from the runtime, which sets `Exited`. If that
fails, the state stays `Stopped`, but the cleanup goes on to the storage step and clears the flag all the same (`cleanup`, `:2189`;
`cleanupRuntime`, `:1142`; `cleanupStorage`, `:2036`; the same in 6.2.1). So a `Stopped` container without a mount is one of two things:

| Flag | How it gets there | Next start |
|---|---|---|
| Still set (old record) | The storage step never ran, for example because the cleanup was killed or never started | Skips the mount, as in this error |
| Cleared | The runtime step failed, the storage step ran | Mounts afresh. The old record isn't the cause |

**Before a start**, if a container is found stopped again. Run by the user. These start, stop and mount nothing, though Podman may update its own
record of a process that has ended:

```
podman inspect --type container --format "{{.State.Status}}" claude
podman unshare grep /merged /proc/self/mountinfo
```

| Seen before the start | Meaning if the start then fails with this error |
|---|---|
| `stopped`, and no `merged` line for this container's storage | **Compatible** with the old record. Doesn't establish it: the flag may have been cleared (above) |
| `stopped`, and a `merged` line for it | The overlay was mounted and visible. Look for missing parts in it instead |
| `exited` | Speaks against the old record: Podman checks the real mount in this state |

If the start then works, the same findings say nothing about the past failure.

**After a failed start** the same commands describe what that start left behind, not what it met. Its own cleanup unmounts the storage, clears
the flag and usually changes the state to `exited`. `exited` or a missing mount *afterwards* is therefore expected under every explanation and
supports none. A later successful start changes the state once more.

**For the past failure** the state before it can't be recovered. Only events are left (`podman events --since … --until … --filter container=claude`),
and they are weak:

- `died` without a later `cleanup` fits a cleanup that never ran. It shows neither the flag nor the mount.
- `cleanup` is logged even when a step of it failed (`fullCleanup`, `:2133`), so it doesn't show that everything was cleaned up.
- The cleanup of a failed start logs no such event. Missing events prove little anyway, because they go through the same journal that may
  have dropped lines.

## 2. The endless "Starting container…"

### Distrobox waits without a limit

For a container that isn't running, `distrobox-enter` starts it and then reads `podman logs --since … -f` until a line
begins with `container_setup_done`. It checks whether the container still runs only when `podman logs` ends, and
that normally doesn't happen while the container runs. `distrobox-init` prints the line once, just before its keepalive
loop. Because it runs with `--verbose`, the shell first logs its own trace of that step as a separate line,
`+ printf 'container_setup_done\n'` (without the quotes in dash). `distrobox-enter` ignores lines that begin with `+`, so the
trace doesn't count.

Running the real script (1.8.1.2, 1.8.2.5 and 1.8.2.6) against a stand-in `podman`, in bash and in dash ([fixture](bazzite-startup/enter_fixture.py)):

| Case | Result, all three versions |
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
| Time | 109, 169 | Not before `--since`, the **cutoff**. This is when *journald received* the line ([`__REALTIME_TIMESTAMP`](https://www.freedesktop.org/software/systemd/man/latest/systemd.journal-fields.html)), by the wall clock |
| Container | 93 | `CONTAINER_ID_FULL` is the full id of this container. The name isn't looked at |
| User | 60 | `_UID` is the user running Podman, as journald saw the sender |

`distrobox-enter` takes the start time once, just before `podman start`, rounded down to the second (line 707), and uses it for
every read. So these stored lines don't count:

- **From an earlier start.** Rightly skipped. Finding *some* `container_setup_done` in the journal proves nothing about this start.
- **From this start, but dated before the cutoff**, because the clock was set back in between. The wait is then as endless as for a lost line.
- **From another container** that had the same name, for example before it was recreated.
- **With another `_UID`.** Not expected here, since the same user starts and reads.

**The cutoff isn't `StartedAt`.** The cutoff comes first. Podman sets `StartedAt` only after the runtime has already started the container
(`oci_conmon_common.go:221`), so a line can be dated between the two, and it counts. If the clock was set back in between, `StartedAt`
can even be earlier than the cutoff. Only the cutoff decides.

Podman's own reader, given six made-up entries, handed on only the three that pass all three checks, including one between the cutoff
and `StartedAt` ([fixture](bazzite-startup/podman_log_fixture_test.go), 5.8.11 and 6.2.1).

So the wait never ends when the line was **not stored** or was **stored but skipped**. The report says the line was absent. Whether
that came from `podman logs` or from the journal itself decides which of the two it is, and isn't known here.

### journald's limit is shared by the whole user session

The manual says the limit applies "per-service, so that two services which log do not interfere with each
other's limits" ([journald.conf](https://www.freedesktop.org/software/systemd/man/latest/journald.conf.html)). That doesn't hold
between a user's own services:

- journald counts per *system* unit (`journald-manager.c:1297`, `journald-context.c:318`), and every user
  service and Podman's `libpod-conmon-….scope` is inside `user@1000.service`. systemd's own test expects that
  name for `…/user@1000.service/server.service` (`test-cgroup-util.c:62`).
- The *default* is 10,000 lines in 30 s. Both numbers can be changed (`RateLimitBurst=`, `RateLimitIntervalSec=` in `journald.conf`; 0 turns the limit off),
  and the user's aren't known. journald multiplies the burst by the free disk space, by 4 with 4 GB free and about 6 with 1 TB. Past that, everything in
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

- **Other programs in the session**, among them the busy one seen in the user service journal.
- **`distrobox-init` itself.** It always runs with `--verbose` (`distrobox-create:999`), which logs every shell step. Its last line is
  the one that gets dropped.

They all add up, Council's own lines included, so one doesn't rule out another.

### The upstream fix

Distrobox's authors merged a fix for this same hang ([#2219](https://github.com/89luca89/distrobox/pull/2219), and
[#2226](https://github.com/89luca89/distrobox/pull/2226) for 1.8.2.6). It stops `distrobox-init`'s trace during the NVIDIA step. The numbers in #2219:

| Case | Lines | `container_setup_done` arrived |
|---|---|---|
| Without `--nvidia` | 2,789 | Yes |
| With `--nvidia`, before the fix | 18,900 | No, it hung |
| With `--nvidia`, after the fix | 2,812 | Yes |

They come from **one configuration**: a CachyOS host with NVIDIA 615.71.09, an `ubuntu:24.04` container and Podman with journald. The Podman, systemd
and Distrobox versions, the journald limits and the number of runs aren't stated. The count depends on the image, the packages and the number of
driver files, so it can't be carried over to this container on Bazzite.

The installed copy very likely has the fix ([above](#what-was-compared)). `distrobox-init` is mounted into existing containers from the host, so they use the
installed one from their next start. What follows from that:

- The NVIDIA trace is a **less likely** part of the cause, unless the copy was updated after the failure.
- What the script still logs here isn't known, and neither is the limit. It could be a small or a large part of the allowance.
- It doesn't show who used the rest. That the busy program did is a **hypothesis**. The fix makes it neither proven nor the only one left.
- The fix makes the loss rarer. It doesn't limit the wait: `distrobox-enter` is identical in 1.8.2.5 and 1.8.2.6, and with 1.8.2.6 the
  lost line still hangs in the fixture above. **Having 1.8.2.6 therefore doesn't rule out this hang.**

Version 2.0.0 (December 2026) is a rewrite in Go. Whether it limits the wait wasn't checked in its code. The author of #2219 says
it doesn't.

### Other ways the line doesn't arrive

| Cause | How to tell | Judgement |
|---|---|---|
| Rate limit | Not stored, and suppression at that moment (see below) | Best fit so far, not proven |
| The line was never printed | The keepalive loop comes after it | Ruled out, if keepalive was really seen |
| Clock set back after the cutoff | Line stored, but dated before the cutoff | Unlikely. Fits only if "absent" came from `podman logs` |
| Container recreated under the same name, or another `_UID` | Line stored with another id or user | Unlikely, same condition |
| journald restarted, or conmon's write failed | journald restart, or a `write_journald failed` warning | Possible |
| Old journal files removed to save space | Journal begins after the start | Unlikely within seconds |
| Low `MaxLevelStore`, or `Storage=none` | Container lines never appear at all | Ruled out if other lines of that start exist |
| Log kept elsewhere (`k8s-file`, `none`) | `podman inspect --format "{{.HostConfig.LogConfig.Type}}"` | Check first: then journald isn't involved |
| Two `distrobox enter` at once | Both use one FIFO, and each deletes it | A separate way to hang (from the source, not run). It doesn't explain an absent line |

### What would settle it

Read-only, run by the user. **While it still hangs**, first note the cutoff. Distrobox saves it nowhere, but it is in the command
line of the waiting `podman logs`, after `--since`, in UTC:

```
pgrep -af "podman.* logs --since"
```

Then, was the line stored? Search the whole boot (`-b`, or `-b -1` for the one before), without `--since`: that would hide a line with a
wrong time, just as Podman does.

```
podman inspect --type container --format "{{.Id}} {{.State.StartedAt}} {{.HostConfig.LogConfig.Type}}" claude
journalctl -b -o json --output-fields=MESSAGE,CONTAINER_ID_FULL,_UID -g "^container_setup_done$" CONTAINER_NAME=claude
```

Two searches that look right mislead ([fixture](bazzite-startup/marker_query_fixture.py), with real traces from bash and dash):

- `MESSAGE=container_setup_done` finds **nothing**, even when the line is there. conmon stores the message with its newline
  (`ctr_logging.c:301`, `:453`), Podman removes it only when reading (`container_log_linux.go:245`), and `MESSAGE=` compares every byte.
  So a stored line would look lost.
- `-g container_setup_done` without `^` and `$` also finds the shell's trace. So a lost line would look stored.

Compare `__REALTIME_TIMESTAMP` (microseconds since 1970) with the cutoff:

| Result | Meaning |
|---|---|
| A line of this start with this id and user, dated at or after the cutoff | Podman should have handed it on. The line wasn't dropped |
| A line of this start dated before the cutoff, or with another id or user | Stored but skipped. The line wasn't dropped |
| Cutoff not noted | The time check stays open. `StartedAt` can't replace it: a line dated shortly before `StartedAt` can still count. It only helps to tell this start from others |
| Only lines of other starts, or none | Not stored, or removed since. Go on below |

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
| Also: line not stored, and this start's other lines (its trace included) break off within the 30 s before the notice, while the container reached keepalive | Strong circumstantial evidence that the line was dropped. Not by whom the allowance was used up |
| Also: the busy program logged at NOTICE or INFO | It drew on the same pool, so it *may* have contributed. It doesn't show that it used the pool up |
| Also: stored NOTICE and INFO lines of `user@1000.service` in the same 30 s, counted per program | Shows who used how much of what was **kept**. The best available hint, but the dropped lines, possibly the larger part, are missing from it |
| No notice | Doesn't rule it out |
| **Proof** | Not possible afterwards: journald keeps no record of what it dropped, or whose it was |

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

A rough estimate for the first row: at two lines per waiting thread and pass, one pass in 30 s, it takes 5,000 waiting threads to reach the *default*
burst of 10,000 lines. So these lines are **unlikely** to fill a default allowance alone. That is as far as it goes:

- It was counted in the source, not measured. Extra passes at each slot release come on top.
- With a lower limit set, or an allowance nearly used up by others, a few lines can be enough to tip it. Council's lines share the pool, if they
  reach the journal at INFO.
- Output of WebKit and of other programs Council's window loads isn't covered.

So Council's share isn't known to be zero, and nothing points to it as the main one. Quieter logging would lower it, but can't guarantee that the
line arrives.

### Recommended limit

Done since in `src-tauri/src/repeats.rs`, for the lines above that weren't limited and for the heartbeat's own steps and stall checks.
It compares reasons without the times, sizes and ids in them. The recommendation was:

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

In this order. None of it was done when this was written. Points 1 and 5 are since in the code, not yet released
([startup-integration.md](startup-integration.md)). The launcher there differs from point 1: it never reads the box's log, and refuses
a box that doesn't finish its setup instead of entering it anyway.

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
2. **Quieten the busy program** at its source, if a count of its stored lines shows that it logs a great deal at NOTICE or INFO. That is worth doing
   for the journal itself, because other services in the session can lose lines too. It isn't a proven fix for this hang. Which program it is, and how, is the user's decision.
3. **Check the installed Distrobox before updating it.** The reported lines suggest that the fix of 1.8.2.6 is already there, and it doesn't limit the wait.
   Don't go by `distrobox version`: the scripts of 1.8.2.6 still say `1.8.2.5` (`distrobox:25`, `distrobox-init:77`), so it can't tell the
   two apart. Ask the package, or look for the fix itself. Both only read:

   ```
   rpm -q distrobox
   podman inspect --type container --format "{{range .Mounts}}{{.Source}} {{.Destination}}{{println}}{{end}}" claude
   grep -nE "^[[:space:]]*set [+-]x$" /usr/bin/distrobox-init
   ```

   `rpm` only knows a copy that came as a package. The second command shows which file the container uses as `/usr/bin/entrypoint`; give that one to `grep` if
   it is another. With the fix, `grep` finds three lines (in 1.8.2.6: 2010 `set +x`, 2190 `set -x`, 2709 `set +x`), without it only the last
   (in 1.8.2.5: 2697). If the fix is missing, Bazzite's normal updates should bring it.
4. **Report upstream**, if the user wants to: to Podman, that `Stopped` trusts the mount record; to Distrobox, that the wait has no
   limit. No earlier report of the first was found in one search.
5. **Council's repeated lines**, as in section 3.

## Limits of this investigation

- Whether the line was dropped, or stored and skipped, is open. That the container reached keepalive and other lines were suppressed doesn't prove the first.
- Whether the overlay was unmounted, and whether Podman's record was old, is open. The error alone shows neither.
- That the installed Distrobox has the fix of 1.8.2.6 is concluded from two line numbers, not seen.
- Who used up journald's allowance, if anyone did, is open. The user's limits and the number of lines per program weren't seen.
- The user's versions, settings, logs and storage weren't seen. "Proven" means in the versions above.
- No real container was started, so the full fail-then-work sequence wasn't reproduced end to end.
- What ended both containers and what the busy program is stay open.
- Sources came from the Go module proxy and Debian, not from GitHub. Distrobox's
  1.8.2.6 came from Fedora. Its reports and pull requests were read as web pages.
- Option C was judged from Council's code, not tried on Bazzite.
