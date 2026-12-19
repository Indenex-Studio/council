# Private worker files

The Council host owns the durable copy in `worker-artifacts/private.sqlite` under its data folder. It survives a stopped worker, a removed worktree and a host restart. It is excluded from the GitHub backup mirror and Knowledge. Protect the host data folder. The database is private to the OS user and is not encrypted. MCP permissions do not isolate processes with unrestricted access to that same user's files.

## Handoff

1. Keep generated files out of version control. On the worker, check that `.council-tmp/` is ignored before writing there, particularly on an SSH device. Local Council workers normally have this exclusion. Use plain ASCII basenames starting with a letter or digit and containing letters, digits, dots, underscores or dashes, up to 128 bytes. Links and subdirectories are rejected.
2. Call `upload_worker_artifact({"name":"change.bundle"})`. Save the returned ID, byte count and SHA-256. Retry the same file after interruption. Council resumes matching uploads, discards incomplete uploads older than seven days on a new upload, and only lists verified files. Limits are 512 MiB per file and 8 GiB or 4,096 files per project including pending transfers. Completed files have no automatic expiry.
3. The coordinator and second seat can use `list_worker_artifacts({"page":0})` to find files by worker thread. Each page has up to 50 entries. Other workers see their own files and those explicitly shared with them.
4. To give an independent reviewer access, the coordinator calls `share_worker_artifact({"id":"…","worker":"3","allow":true})` for each file. Use `false` to revoke future reads. Existing downloads remain on the recipient's device.
5. Call `download_worker_artifact({"id":"…"})` on the receiving device. Council materializes a verified copy under its private `worker-downloads/` folder and returns the path. Both devices need the updated Council helper. Transfers use the existing authenticated socket, forwarded over SSH for remote workers. No private file contents belong in messages, Knowledge or a public branch.

## Unpublished review

On the authoring device, use `git bundle create .council-tmp/change.bundle BASE..HEAD` and `git diff --binary --full-index --output=.council-tmp/change.patch BASE HEAD`. Replace BASE with the trusted merge-base commit ID. Send both files privately and identify the exact HEAD. Include logs, benchmark results, screenshots and binary models as separate files.

A reviewer with the base objects can run `git bundle verify PATH` and `git bundle list-heads PATH HEAD`. Check the full tip and inspect the patch. A patch supplied by the author alone cannot establish that it matches the commit. For independent reconstruction use an authorized isolated repository with the trusted base, fetch the local bundle's HEAD there and compare its binary diff to the supplied patch. Never execute received code or modify a read-only checkout. If the reviewer cannot reconstruct or inspect the exact commit, withhold a passing verdict. Pass the verified full SHA as `reviewed_commit` to `record_review`. Council checks the source worker's current HEAD. The original device must be reachable for that check.

## Codex cloud

The existing cloud CLI has no Council socket or general file download. Only explicitly requested small files can travel back through successful streamed command output. The worker brief describes the `COUNCIL_FILE_V1` frame format. Each 3,072-byte chunk uses a separate completed command event. The receiver consumes marked events before raw event storage. The provider can still see command output. Never send secrets. The 4 MiB cap is an upper bound and many commands may be impractical.

Detached streams, omitted output and truncation can prevent delivery. Replay from zero while the cloud workspace still exists. Check the local listing against the expected digest. Once a file is verified on the host it no longer depends on the cloud workspace. There is no retrieval of missing bytes after that workspace disappears and no fallback through GitHub.
