# T234 desktop dashboard candidate

`dashboard.patch` is a complete Git patch for the pinned Studio T234 commit.
It includes the dashboard source, tests, fixtures and six shared wiring edits.
Replay needs only the patch and the T234 source objects. The packaging branch
and its verification files stay outside the resulting application tree.

| Input or result | Git object |
| --- | --- |
| T234 base commit | `3055e62015bcd7686d7fac1fcbf95819ca726515` |
| T234 base tree | `c8ce42d206e8f5a384c4fb2a5bd834f85631ee74` |
| T211 dashboard commit | `ed0bfebc23db7e0ea2a2afcf93b2aea0caddb9b1` |
| T191 ancestor used to isolate T211 | `799ae651900f299aea68d37629e8e8fcf21dbf1b` |
| **Resulting application tree** | **`30d11109bbd0c2819f4b4fed1730340be1c759ea`** |

Patch SHA-256 is `64c7541b27e688d128dda637dee1d7995d378f66e3e4c8897afaa7f9584d1aca`.

## Verify offline

From this directory, point the verifier at a local repository containing the
T234 commit and its tree. It can be bare. The current branch is irrelevant.

```sh
python3 -B verify.py --repo /path/to/council
```

The verifier checks the patch digest, applies it to an isolated index in
`/dev/shm`, checks the complete tree and compares the candidate Remote
generator's output with T234's original dispatch file. It removes its temporary
objects on exit and leaves the input repository untouched.

To materialize the delta in a separate clean T234 checkout, use the absolute
path to this package's patch. Run these commands at that checkout's root.

```sh
set -e
patch=/absolute/path/to/dashboard-candidate/dashboard.patch
test "$(git rev-parse HEAD)" = 3055e62015bcd7686d7fac1fcbf95819ca726515
test -z "$(git status --porcelain)"
git apply --check --index "$patch"
git apply --index --whitespace=error-all "$patch"
test "$(git write-tree)" = 30d11109bbd0c2819f4b4fed1730340be1c759ea
python3 -B scripts/gen-remote-dispatch.py --check
```

## Integration scope

- The edits to `src-tauri/src/lib.rs` keep T234's outgoing module, routing
  commands and cloud recovery registrations. The new command in
  `src-tauri/src/commands.rs` checks the Tauri-provided window label before
  reading project metadata or sampling this machine.
- `scripts/gen-remote-dispatch.py` keeps clipboard and routing exclusions and
  excludes the snapshot command. Generated Remote dispatch is byte-identical
  to T234.
- `src/lib/api.svelte.ts`, `src/lib/devmock.ts` and `src/views/Settings.svelte`
  add the manual desktop panel alongside Model routing. The two optimization
  directories match T211 byte for byte. All 41 paths have the same added
  and removed lines as T191 to T211.
- No T226 scheduler or recovery changes are included. Measured throughput
  remains unknown without authorized, complete attempt evidence.

## Targeted checks

The isolated replay passed five Rust snapshot checks with synthetic SQLite
data and ten mounted tests covering desktop refresh, expiry, Remote exclusion,
routing and recovery. A separate in-memory tab-switch test confirmed that a
late response after visiting Model routing is discarded until manual refresh.
Scoped Svelte diagnostics reported zero errors and warnings. No full app build
or live provider session was used.
