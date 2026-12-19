# Safe editing requirements

This is a design proposal. The [current publisher](managed-patches.md) only creates eligible files at the root of a local checkout. It never authorizes an existing-file edit or nested create.

## Why a normal writable checkout is insufficient

A regular filesystem rename can consume a different directory entry from the one reviewed. A writer can also change the contents without changing the inode. Landlock can constrain locations, but it cannot make a mutable staging name identify immutable bytes. A file lease cannot pin a name. Checking again after a rename only detects a conflict after the wrong contents may have been published. Reversing that rename can hide a successful atomic save by an editor.

## Candidate implementation

Use a dedicated workspace service that exclusively owns a versioned backing store. Expose a filesystem view to editors, Git and workers, for example through FUSE. The backing store and service descriptors must be inaccessible to those clients. An ordinary checkout with a cooperating lock file cannot satisfy this prerequisite.

1. Resolve the requested entry under the assigned root. Reject metadata, instruction files, special files, links, mount crossings and unknown ancestry. Capture the workspace identity, parent chain, entry generation, input digest and exact proposed bytes. Show the same diff to the reviewer.
2. Put the new contents in an immutable private object. Bind its digest and the input generation to the pending worker, turn, item, RPC and approval. No client may supply a replacement object at commit time.
3. Route all mutations through the service, including writes through open handles, truncation, links, renames and saves by external editors. Block managed commits while a writable handle or dirty mapping exists. Disable unsupported caching and writable mappings until coherent invalidation can be demonstrated.
4. After the provider's terminal decline, revalidate the worker policy, exact grant issuance and request. Serialize revocation, shutdown and the namespace transaction. Atomically compare the reviewed parent and file generations and change the entry to the immutable object only if all checks still pass. A nested create requires the same transaction with an absent leaf. A conflict leaves current names and contents untouched.
5. Journal the consumed request ID and commit together. On a crash, query the durable result before reporting or retrying. Keep prior objects until readers have released them. Reclaim only service-owned, unreferenced objects inside private storage. Never exchange or remove a user-visible name for recovery.

## Acceptance criteria

Test same-length in-place writes, writable descriptors, atomic editor saves, parent moves, symlink and hardlink insertion, substituted staging bytes, expired grants, publication interrupted by shutdown, duplicate replies and crash recovery. Verify both the visible paths and bytes, including when a competing save has identical contents. Demonstrate that no observer can see an unreviewed intermediate version.

Keep unrestricted checkouts, unsupported mounts, standalone folders, devices, cloud jobs, private scratch and read-only seats outside this adapter. Device or scratch support requires the same guarantees at the actual storage and namespace boundary. This design does not require or grant broader provider access.
