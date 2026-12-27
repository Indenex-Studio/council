# Why Council didn't start on Bazzite KDE, and what to do

An investigation for v0.1.69 at `afa015e`. It changes no code: everything recommended here waits for the
user's approval. It was done in a cloud container from upstream source and stand-ins. Nothing on the user's
computer was read or changed, and no real container, journal or desktop was used.

## In short

| Question | Answer | Confidence |
|---|---|---|
| Why did `podman start` fail with 125? | Podman worked in an **unmounted** container folder. Its own code trusts an old "already mounted" record when a container is `Stopped` but not cleaned up. | High that the folder was unmounted or lost its mount. Medium that the old record is why. What caused that state is unknown. |
| Is the container damaged? | Unlikely. The code repairs a missing `/etc/passwd` and a missing `/etc`, and the next start worked. | High |
| Why did the later start hang? | Distrobox waits, without a limit, for one log line. If that line is lost, it waits for as long as the container runs. | High (reproduced) |
| Why was the line lost? | journald's rate limit fits: all of a user's services **share one** allowance, so another busy program can use it up. | Medium. The mechanism is proven, not that it happened here. |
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
| Mount removed during the start, by another program | Yes | Yes | Possible. Podman's own cleanup is excluded by the container's lock, so it would take something else, such as `podman unmount` |
| Late cleanup from the stop 13 minutes earlier racing the start | Only through the row above | Yes | Unlikely: long gap, same lock |
| `passwd` missing in the overlay | No, Podman creates it | – | Ruled out for these versions |
| `/etc` missing or hidden in the overlay | No, Podman creates it | No, it would still be missing | Ruled out for these versions |
| Missing lower layer, damaged storage or disk | No, the mount itself would fail | No, unless something repaired it | Unlikely. Not checked on the disk |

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
that doesn't happen while the container runs. `distrobox-init` prints the line once, just before its keepalive
loop. Running the real script against a stand-in `podman` ([fixture](bazzite-startup/enter_fixture.py)):

| Case | Result, both versions |
|---|---|
| The line arrives | Enters |
| The line is lost, the container runs | Still waiting when the test stopped it after 6 s; the source has no limit |
| `podman logs` ends early, the line is in the log | Reads the log again and enters |
| `podman start` fails with 125 | Exits with 125 at once, no second try |
| The container already runs | Enters without reading the log |

The third row matters: a line that is *in* the journal is found on the next read. "Absent from the journal" is what
makes the hang permanent. The app-menu entry has `Terminal=false`, so neither fault shows the user anything.

### journald's limit is shared by the whole user session

The manual says the limit applies "per-service, so that two services which log do not interfere with each
other's limits" ([journald.conf](https://www.freedesktop.org/software/systemd/man/latest/journald.conf.html)). That doesn't hold
between a user's own services:

- journald counts per *system* unit (`journald-manager.c:1297`, `journald-context.c:318`), and every user
  service and Podman's `libpod-conmon-….scope` is inside `user@1000.service`. systemd's own test expects that
  name for `…/user@1000.service/server.service` (`test-cgroup-util.c:62`).
- The default is 10,000 lines in 30 s, times 4 with 4 GB free and up to about 6 with more. Past that, everything is
  dropped until the 30 s are over.
- The count is separate per level. conmon writes a container's stdout as INFO (`ctr_logging.c:268`), the same level
  as ordinary output of most programs. `distrobox-init` merges its stderr into it (`exec 2>&1`, line 31).

With systemd's own functions ([fixture](bazzite-startup/journald_fixture.c)): a noisy user service and conmon land in
the same `user@1000.service` bucket, 40,000 of 100,000 noisy lines are kept, and the container's next line is dropped.

So a busy, unrelated program **can** remove the line. Two things could have filled the allowance:

- **The busy program** seen in the user service journal.
- **`distrobox-init` itself.** It always runs with `--verbose` (`distrobox-create:994`), which logs every shell step.
  Distrobox's authors merged a fix for this same hang in October 2026: about 18,900 lines with `--nvidia`, 2,800
  without ([#1589](https://github.com/89luca89/distrobox/issues/1589), [#2219](https://github.com/89luca89/distrobox/pull/2219),
  [#2226](https://github.com/89luca89/distrobox/pull/2226)). Those are the reporters' numbers. Its last line is the one that gets
  dropped. The 1.8.2.5 source doesn't have the fix. Whether the installed copy does, or the container uses `--nvidia`, isn't known here.

The two add up, so one doesn't rule out the other.

### Other ways to lose the line

| Cause | How to tell | Judgement |
|---|---|---|
| Rate limit | "Suppressed N messages from user@1000.service" covering the start | Best fit so far |
| The line was never printed | The keepalive loop comes after it | Ruled out, if keepalive was really seen |
| Clock set back after the start | Line present, dated before the start; `--since` skips it | Unlikely, and the line wouldn't be absent |
| journald restarted, or conmon's write failed | journald restart, or a `write_journald failed` warning | Possible |
| Old journal files removed to save space | Journal begins after the start | Unlikely within seconds |
| Low `MaxLevelStore`, or `Storage=none` | Container lines never appear at all | Ruled out if other lines of that start exist |
| Log kept elsewhere (`k8s-file`, `none`) | `podman inspect --format "{{.HostConfig.LogConfig.Type}}"` | Check first: then journald isn't involved |
| Two `distrobox enter` at once | Both use one FIFO, and each deletes it | A separate way to hang (from the source, not run). It doesn't explain an absent line |

### What would settle it

Read-only, for the time of the hang. The first asks for journald's own notices, the second for the container's lines:

```
journalctl --since "…" --until "…" MESSAGE_ID=a596d6fe7bfa4994828e72309e95d61e
journalctl --user --since "…" --until "…" CONTAINER_NAME=claude
```

Confirmed when the notice names `user@1000.service` and its window covers the moment the container's lines break off.
The notice is written only with the first message after the window, so look a minute further. Only yes or no and the
counts are needed, no log text.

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
2. **Quieten the busy program** at its source. Everything in the session loses log lines while it runs, not only
   Council's container. Which program it is, and how, is the user's decision.
3. **Update Distrobox** with Bazzite's normal updates, for the reduced start-up log. It doesn't add a limit to the wait.
4. **Report upstream**, if the user wants to: to Podman, that `Stopped` trusts the mount record; to Distrobox, that the wait has no
   limit. No earlier report of the first was found in one search.
5. **Council's repeated lines**, as in section 3.

## Limits of this investigation

- The user's versions, settings, logs and storage weren't seen. "Proven" means in the versions above.
- No real container was started, so the full fail-then-work sequence wasn't reproduced end to end.
- What ended both containers and what the busy program is stay open.
- Sources came from the Go module proxy and Debian, not from GitHub. Distrobox's reports were read as web pages, without their diffs.
- Option C was judged from Council's code, not tried on Bazzite.
