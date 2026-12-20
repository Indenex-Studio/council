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
