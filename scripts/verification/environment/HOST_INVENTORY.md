# Producing a named runner inventory

**Studio Council at [`c3c98b56`](https://github.com/Indenex-Studio/council/tree/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34) cannot establish whether a worker has Cargo before launch.**
With only the records below, pass `inventory=None` to [`assess`](suitability.py)
for an independently authorized request. The result is `unknown / missing_inventory`.
No adapter can safely recover missing observations by joining these records.

## What the host actually has

| Pinned source | Available facts | Limit for a named worker |
| --- | --- | --- |
| [DeviceConfig](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/devices.rs#L26-L37) and [list_devices](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/mcp/tools.rs#L374-L381) | Editable device name, SSH destination, helper, project repository mapping and placement defaults | A mapping says where a checkout should be. It supplies neither a measured environment nor an authorization for this project and runner. |
| [Node allowlist](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/node.rs#L20-L40), [hello](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/node.rs#L95-L99) and [device check](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/commands.rs#L1648-L1653) | Council version, machine details and path or null for `claude`, `codex`, `git`, `gh`, `systemctl` | Cargo, rustc, cc, printf, Node and npm are outside this check. Git gets a path only. There are no tool digests, archive pins or observation times. |
| [Local setup](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/commands.rs#L95-L118) and [device setup](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/scripts/setup-device.sh#L131-L163) | Model CLI setup and optional installation steps. Runner installation delegates to external scripts. | An installation step cannot establish the current contents of the worker environment. Do not ingest account reports. |
| [Runner rows](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/runners.rs#L17-L33), [service listing](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/runners.rs#L98-L105) and [overview](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/runners.rs#L132-L153) | Device, label, error and systemd CI unit name, state and user/system scope | An active service does not identify the worker process or its tools. A system listing failure can leave only user units. An empty list cannot prove absence. |
| [Codex placement](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/projects/mod.rs#L646-L657), [launch arguments](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/projects/worker.rs#L789-L808) and [Claude placement](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/projects/claude_cloud.rs#L237-L259) | Optional Codex environment selector or Claude repository and base commit | Neither binds a concrete image and its installed tools to a future worker. [Worker registration](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/projects/worker.rs#L55-L70) tracks a thread generation and control channel. |

A redacted example from the [existing desktop fixtures](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src/lib/devmock.ts#L267-L271)
shows why a conversion would be misleading. Device `laptop` returns `ok=true`
and a Git path. Its two CI units are inactive. The device check omits Cargo
entirely, as does the real node protocol. Both a laptop with Cargo and one
without it can produce those observations. Keep the answer `unknown` in both
cases. Do not promote a path, service label, free-text worker error or prior
session result into a tool measurement.

## Offline device collector

[`collector.py`](collector.py) implements the tool-file portion of step 2
below for Linux. It is import-only, disabled without a separate host approval
and disconnected from registration, SSH and launch. Test it from the Council
root using Python 3.11+ and isolated `/dev/shm` files.

```sh
timeout 15s python3 -EsB -m unittest discover -s scripts/verification/environment -p 'test_collector*.py' -v
```

The trusted device host controls enrollment and all path choices. See the
[scratch setup](test_collector.py) for a complete, non-executing example.

1. Resolve the intended worker context independently. Construct a `Scope`
   with `kind`, `project`, `runner`, `trust_domain`, `target`, `policy_sha256`
   and a fresh `request_id`. The policy must bind the approved resolution
   paths and expected hashes. Never accept an approval or descriptor from a
   worker. The request carries no path, search command or tool override.
2. Enroll exactly the names for the requested kind in [`TOOL_NAMES`](suitability.py).
   For each, supply `ToolPin(path, parent_fd, sha256)` with an absolute
   `Path`, an already-open descriptor for its approved parent, and the
   independently pinned lowercase SHA-256. Hold the descriptor open and
   keep the directory stable until collection completes. Only enroll protected
   local tool locations outside all checkouts, credential stores and user
   caches. An authoritative location must have no alternate lookup fallback.
3. Pass the host's `Approval(scope, valid_from, expires_at, tools)` separately
   to `collector.collect(request_scope, approval=grant)`. Use trusted Unix
   seconds and a short validity window. The caller owns all original handles
   and must enforce revocation, request uniqueness and a hard outer timeout.

The collector validates the entire request and pin set before file I/O.
The final filename must equal its tool name. Hidden components, traversal,
this checkout, symlinks and group/world-writable parent directories are
excluded. It checks directory identity against the retained handle, reads
only single-link, non-writable regular files with execute bits, and rechecks
the names after all reads. It never searches PATH, enumerates directories
or invokes a tool. Limits are five tools, 32 path components, 256 MiB per
file and 512 MiB total in chunks up to 1 MiB. The 10-second monotonic deadline
is cooperative and cannot interrupt a blocked filesystem call.

`collect` returns unsigned UTF-8 JSON bytes. A rejected request, invalid
clock, expired approval or deadline returns only `status=unknown` and a fixed
reason. Otherwise the fields are `observed_at` (start time), `scope_sha256`
and `tools`. The scope digest binds the request for correlation only. It uses
SHA-256 over `council/tool-observations/v1`, one NUL byte and the seven scope
fields encoded as sorted compact JSON. No raw paths, device labels, versions,
image claims, errors or file bodies are emitted.

| Tool state | Meaning at the enrolled location |
| --- | --- |
| `present` | The observed SHA-256 matched the pin. Only this state includes `sha256`. Execution permissions, dependencies and version still require independent evidence. |
| `absent` | The leaf was missing on both checks under the same stable, enrolled parent. This says nothing about other locations. |
| `inaccessible` | Access was denied or the file had no read bits. |
| `changed` | The digest differed or the collector detected a substitution or change during measurement. |
| `unknown` | The parent was unavailable, a path or file was unsafe, a size limit was exceeded or another read failed. |

Preserve the exact bytes for later authenticated transport. The collector
neither authenticates them nor selects a runner. Even authenticated tool
observations alone leave suitability unknown. Only a trusted host can bind
the matching digest to a measured version, confirm that an absent location is
authoritative, and supply the other inventory facts for the same observation
window. Never translate `inaccessible`, `changed` or `unknown` to `null`.

## Minimum host changes

1. **Bind one candidate.** Resolve the intended local device or cloud placement
   before [thread creation and workspace allocation](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/projects/mod.rs#L514-L567).
   Independently authorize a stable runner identity for the project and trust
   domain. Bind it to the actual execution context, including any container
   or distrobox, image and target. The [SSH connection](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/devices.rs#L100-L114)
   accepts new host keys on first use. Require separate enrollment for the
   inventory issuer. If the cloud selector cannot be bound before dispatch,
   leave it unknown. Never transfer facts from the launcher.
2. **Produce one bounded observation.** A trusted host or provisioner outside
   worker control must measure the tools and pinned inputs in that context.
   Supply the [existing inventory format](README.md#advisory-suitability-before-launch)
   directly as a protected snapshot of at most 1 MiB. If device transport is
   needed, use a dedicated read-only operation for the approved request. Keep
   the node program allowlist unchanged. Do not collect credentials, account
   data, environment dumps, paths or tool logs in the report.
3. **Separate requirements from observations.** Derive the recipe, policy,
   tool versions and expected hashes independently. For T219 measure all five
   tools, both locks, manifest, harness, sources, offline index and all 36
   archives. A verified absence may be encoded as `null`. An unexamined tool,
   timeout, permission error or unverifiable input leaves the observation
   incomplete. Never copy expected pins into observed fields to fill gaps.
   Even a verified Cargo absence alone is insufficient for the current
   evaluator if the remaining inventory cannot be measured. Return `unknown`
   in that case.
4. **Authenticate and expire.** Bind observation and expiry times to the exact
   inventory bytes. Verify the issuer's authority for this purpose and scope,
   using a trusted clock and host age limit. Preserve the bytes through
   transport. [The current hello reader](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/devices.rs#L194-L201) parses
   JSON into a value. Re-encoding it or stamping retrieval time on it cannot
   supply the missing proof. Invalidate on remapping, image change or revocation.

Call `assess` once for the authorized candidate. No result chooses a replacement
or grants permission to launch. Recheck the actual workspace on arrival.

## Offline decision check

Run the existing tests from the Council root.

```sh
timeout 15s python3 -EsB scripts/verification/environment/test_suitability.py -v
```

These are evaluator results from the [existing receipt fixture](test_suitability.py),
with other pins elided. The fixture models a verifier for runner `first`.
It provides no evidence about a real device. Its observation time is 90,
expiry is 120 and maximum age is 10 seconds unless shown otherwise.

| Evidence presented to the evaluator | Decision |
| --- | --- |
| Complete authenticated inventory, `tools.cargo = null`, now 100 | `unsuitable / missing_tool`, tool `cargo` |
| Same report at 101, or at 120 with maximum age 60 | `unknown / not_fresh` |
| Cargo key omitted from an otherwise authenticated report | `unknown / invalid_inventory` |
| No inventory available | `unknown / missing_inventory` |
| No verifier or failed authentication | `unknown / unauthenticated` |
| Different project, runner or trust domain | `unknown / scope_mismatch` |

The earlier missing-Cargo worker could have been flagged before launch only
with fresh, authorized evidence of absence. Studio's registration records
cannot establish that condition or identify a suitable alternative.
