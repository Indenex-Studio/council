# Scoped permissions

## Owner configuration

Desktop Settings → Workers → Scoped permissions saves immediately, independently of the other settings. Select the project, local worker worktree or coordinator folder, operations and duration. **Grant now** adds rows, **Revoke** withdraws an individual row. Persistent rows have no expiry. Check for overlapping rows when revoking access.

Settings gets the coordinator workspace from the desktop command `coordinator_grant_scope(project_id)`, which uses the same directory as seat creation. For projects without a local repository this is the project's own `projects/<id>/files` directory under Council data. No seat has to be running. Council checks the exact workspace and repository or board when saving a coordinator grant. Workers cannot inherit it.

Desktop-only describes the owner configuration interface. The Tauri commands `grants_get` and `grants_set(before, next)` are absent from Remote and MCP. The local policy file is `permissions.json` under Council’s config directory. It is excluded from settings sync. Writes compare the previous list and atomically replace the file. Older rows without policy bindings appear revoked. No grants ship enabled.

## Enforcement

* Paired Council Remote clients use the same desktop backend. An owner can answer a pending request there. A paired client cannot create a grant, change its scope or turn a scoped approval into a session-wide exception. Settings and project changes through any interface can revoke permissions.
* SSH workers and Codex cloud tasks cannot attest local confinement. They receive no scoped grants. Council blocks new remote or cloud launches and resumes in scoped projects, including implicit device and cloud defaults. Finish nonlocal work before enabling local grants. Stopping a cloud connection detaches it. Council cannot stop or verify an already dispatched cloud job. Its branch delivery is separate from scoped publication.
* Council checks the project, role, device, workspace, tool, operation, optional exact argv, target, validity and expiry. Unknown CLI requests go to the owner. A coordinator configured to delegate may instead have its own requests declined. Read-only workers cannot elevate through a command grant. Projects without a grant history retain legacy CLI launch configuration. The old global automatic approval mode no longer approves host requests.
* First opt-in replaces broad CLI preapprovals on restart. Scoped Claude sessions use host approval, with no blanket shell, edit or external MCP approvals. Scoped launches disable project-provided CLI settings, account connectors, broad web access, built-in computer and browser control and Codex external MCP servers. Project instructions, roles and tool exclusions remain in force. Council can only check operations surfaced by the provider. Normal activity inside a provider’s own sandbox does not produce an approval for every operation.

## Policy changes and recovery

Security-relevant settings and project changes conservatively revoke affected grants, including changes to instructions, tool configuration, repositories, allowed sites or command rules. Regrant after reviewing the new rules. Saving an unrelated appearance preference does not change the policy. The policy fingerprint also guards against stale restored data.

First opt-in invalidates existing legacy launches in the project. Scoped sessions check their launch policy, profile, workspace and active grant rows before queued commands, at MCP entry and every 250 ms. Adding, expiring or revoking a matching row can pause the session. A newly issued grant has a different identity even when its contents match a revoked row.

Council withdraws MCP access, closes the test server, requests interruption and stops the CLI process group. It keeps the thread, messages, provider session ID, branch, uncommitted work and worker scratch directory. Open approvals close without replay. Review the last messages and worktree before resuming. The next launch rebuilds provider configuration. An interrupted external operation may have partially completed. Council cannot roll back its effects.

## Grantable actions

* The opt-in Hearthwood preset expands into separate rows for the selected role. Writable Codex workers can receive literal local reads, builds, tests, staging named files with `git add --`, commits with a message and branch creation. Command approvals require the execution host to identify the canonical workspace as the current directory. Claude Bash input cannot establish this, so existing Bash grants are inactive and shell requests need owner approval. Both backends support loopback fixtures and configured project GitHub reads. Claude file tools support confined reads, individual edits and new files. Codex file changes remain subject to its native sandbox and owner prompts. Coordinators and read-only seats receive GitHub reads only. GitHub must be enabled. A board has its own target.
* A JSON argv array such as `["cargo","test","--lib"]` narrows an operation. It cannot authorize an unsupported command. Builds, tests, hooks and Git filters execute repository code. Grant these only in trusted projects. File adapters must maintain confinement while opening files.
* Browser delegation requires a configured, enabled Claude MCP server named `browser`, project coordinator approvals, a matching grant and an exact host entry in Allowed websites. Wildcards and subdomain inheritance do not apply. Navigation accepts only `mcp__browser__navigate` with one HTTPS URL. Downloads accept only `mcp__browser__download` with the exact granted HTTPS file URL and no extra parameters. Credentials, ports, encoded paths, queries, fragments and traversal are excluded for downloads. The trusted browser server must prevent redirects outside the approved source and confine output. Council validates the initial request and cannot inspect the external server’s transfer. Never put secrets in a grant.
* Only a coordinator with an explicit repository grant can publish through `open_pr`. Council checks the worker branch, current review, clean state and required owner visual sign-off again after confirmation. Browser clicks, purchase or account actions, production, destructive commands, visual sign-off and arbitrary shell execution have no grantable operation.

## GitHub and launch checks

Reviewers resolve the full branch SHA before inspecting files and call `record_review` with `id`, `expected_sha`, `passed` and `summary`. A moved branch invalidates the verdict. Older reviews without a reviewer-supplied SHA need a fresh review before publication. Each attempt also pins the review and required visual decision IDs. Council rechecks the latest decisions and commit before pushing, creating a missing label or opening the PR. A replacement decision on the same commit requires a new publication attempt. A push already sent cannot be withdrawn.

Local publication requires one effective fetch URL and one effective push URL for the configured GitHub repository. Council verifies the checked-out branch, its tip and the review and visual approval records. It pushes only the approved SHA through isolated Git configuration over HTTPS using gh authentication. SSH worktrees cannot publish. For cloud branches already on GitHub, Council checks the remote SHA. A coordinator spawning a worker with an issue needs a separate owner decision to claim it, even when routine GitHub confirmations are off.

Board reads use the same project, board and project revision from authorization through cache insertion. Changing project settings invalidates outstanding reads. The coordinator can move only a unique issue in the configured repository. Council verifies its board and card IDs again after confirmation. Issue creation captures the repository and optional board together. Changing project settings while creation is pending stops subsequent board writes, even after switching back. If the issue already exists, the error includes its URL.

Codex probes the selected account and workspace on every launch. Chat seats probe features and workers also probe MCP servers. Discovery results are never shared across accounts. A failed or unrecognized inventory stops launch. Scoped Codex sessions set web search to disabled at launch, thread start and resume. Council requires the local app server to confirm the setting before opening a thread. Unsupported or unverified responses stop startup. Council never removes a rejected restriction to retry startup. Check the selected account’s tools and restart the thread after resolving the error.

## Loopback test server

A writable local worker with a server grant calls `sandbox_server` with exactly `html` and `seconds`. It receives a random URL on an OS-assigned port on `127.0.0.1`. Only GET and HEAD for that path and exact Host are accepted. One fixture per worker, at most 256 KiB and 1–300 seconds. The adapter serves a fixed in-memory response with browser sandbox and restrictive content security headers. It never launches a shell, runs a development server, opens files or makes outbound requests.

Call `stop_sandbox_server` to close the fixture early. Deadline, worker exit, stale session or revocation also close it, including a stalled connection. The adapter rechecks permission before responding and every 100 ms. No port forwarding or external preview is provided.

## Integration

Run `cargo test -p council-permissions --lib` from src-tauri for the standalone evaluator and loopback tests. Use `projects::routine::permits(st, &thread, request)` with a freshly loaded thread at dispatch. The crate also exposes `evaluate` and `approval` with trusted context including allowed sites. Browser requests additionally need `routine::route` to check project switches. Use `Request::File` and `Request::Command { tool, argv, cwd }` for file and argv adapters. Never substitute a launch directory or model-provided path for the execution host’s current directory. Reserve `Request::IsolatedServer` for the built-in fixture. Schedulers must recheck every operation and never cache positive decisions.
