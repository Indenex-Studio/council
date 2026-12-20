# Codex cloud restart acceptance for T228

The fixture targets Studio T208 `a9df37bc431aa19351099d81f505859add44f72c`, tree `c9e95aaf7cd06f0746af74db847be25d9cc47d4b`. It requires that commit in the local Git object database, Python 3.12+, Node and Council's cached frontend dependencies. Run from the repository root.

```sh
python3 -B scripts/verification/recovery-ui/run.py
python3 -B scripts/verification/recovery-ui/run.py --with-fix
```

The first command runs strict acceptance assertions on the original export. **Four of eight checks fail on this pin**, so exit 1 is expected. The second applies `monitor.patch` only to a new temporary export. All eight checks pass there. The runner uses the Council scratch volume when present and otherwise honors `TMPDIR` (tested with `TMPDIR=/dev/shm`). It installs and fetches nothing. The test gets its Vitest filename inside the export only.

## One restart, eleven threads

The test mounts the actual project sidebar, Workers pane and thread view in jsdom, using the desktop API wrappers. Synthetic IPC returns only worker lists, project group listings and thread reads. Any other command fails the no-write assertion, including sends, retries and resumes.

- At restart, eight writable tasks have passive local monitors and unknown cloud status. The project sidebar groups three stopped read-only reviews separately.
- After 65 minutes, only the open thread receives new provider activity. The other seven show stale status and the original progress age. Six have distinct prior busy receipts. One has only the local “busy for 0 min” string. CLI checks, original thread start, busy replies and progress have distinct times.
- Opening all eleven threads must leave drafts empty or absent. The fixture simulates a provider update and the backend's stale flags. It does not establish whether a real backend detects silence or can reconnect.

## Findings and proposed patch

The original UI preserves provider activity age, stale status and read-only history. It sends no synthetic turn. It omits local-only monitoring from list and thread status, labels passive controls “Interrupt” and “Stop”, and leaves busy timestamps out of the lists.

The patch identifies passive monitoring, removes its unlabeled start timer and exposes only “Stop monitor” for its process controls. It adds progress age and confirmed busy time to the sidebar tooltip and accessible name, and displays the receipt alongside the age in the Workers pane. It uses the existing `passive`, `state`, `last_activity` and `last_busy` fields. T208 supplies no dedicated monitor restart timestamp. Neither `since` nor `started_at` establishes one.

The patch is a proposed frontend change for integration review. No application files are changed on the fixture branch.
