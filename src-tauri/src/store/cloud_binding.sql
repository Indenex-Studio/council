-- Only a new launch can establish provenance. Never backfill a provider
-- session from mutable project settings, even if its branch still matches.
CREATE TABLE IF NOT EXISTS codex_reservations (
    thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    project_id TEXT NOT NULL,
    reserved_repo TEXT NOT NULL COLLATE NOCASE CHECK(length(trim(reserved_repo)) > 0),
    reserved_path TEXT,
    branch TEXT NOT NULL CHECK(length(trim(branch)) > 0),
    base TEXT NOT NULL CHECK(length(trim(base)) > 0),
    account_id TEXT NOT NULL CHECK(length(trim(account_id)) > 0),
    cloud_env TEXT,
    sent INTEGER NOT NULL DEFAULT 0,
    session_id TEXT
);
CREATE INDEX IF NOT EXISTS codex_branch_owner ON codex_reservations(branch, reserved_repo);
CREATE TRIGGER IF NOT EXISTS codex_binding_immutable
BEFORE UPDATE OF thread_id, project_id, reserved_repo, reserved_path, branch, base, account_id, cloud_env
ON codex_reservations BEGIN
    SELECT RAISE(ABORT, 'Cannot retarget a cloud reservation');
END;

-- Save the first receipt in the same transaction as the thread session.
CREATE TRIGGER IF NOT EXISTS codex_first_receipt AFTER UPDATE OF session_id ON threads
WHEN old.session_id IS NULL AND length(trim(new.session_id)) > 0 AND new.cloud = 1 BEGIN
    UPDATE codex_reservations SET session_id = new.session_id
    WHERE thread_id = new.id AND sent = 1 AND session_id IS NULL;
END;

-- Local worktrees also need an original owner. Never infer it for legacy
-- branches from a project's current GitHub settings.
CREATE TABLE IF NOT EXISTS worktree_reservations (
    thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    project_id TEXT NOT NULL, reserved_repo TEXT COLLATE NOCASE, reserved_path TEXT,
    branch TEXT NOT NULL, base TEXT NOT NULL, worktree TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS worktree_binding_immutable BEFORE UPDATE ON worktree_reservations
BEGIN SELECT RAISE(ABORT, 'Cannot retarget a worktree reservation'); END;

CREATE INDEX IF NOT EXISTS worktree_branch_owner ON worktree_reservations(branch, reserved_repo);
CREATE INDEX IF NOT EXISTS worker_branch_lookup ON threads(branch) WHERE branch IS NOT NULL;

-- Both launch paths own a branch from reservation onward, including during
-- preparation. Keep the original pins even after a project has been edited.
CREATE VIEW IF NOT EXISTS worker_branch_claims AS
SELECT thread_id, project_id, branch, reserved_repo, reserved_path FROM codex_reservations
UNION ALL
SELECT thread_id, project_id, branch, reserved_repo, reserved_path FROM worktree_reservations;

-- Match T20: either the pinned checkout path or the case-insensitive GitHub
-- name identifies a conflict. Only unpinned workers use current project
-- identity as a conservative veto. They cannot authorize publication.
CREATE VIEW IF NOT EXISTS exclusive_worker_branches AS
SELECT r.thread_id FROM worker_branch_claims r
WHERE NOT EXISTS (
    SELECT 1 FROM worker_branch_claims other
    WHERE other.thread_id<>r.thread_id AND other.branch=r.branch
      AND (other.reserved_path=r.reserved_path OR other.reserved_repo=r.reserved_repo COLLATE NOCASE
           OR (r.reserved_repo IS NULL AND r.reserved_path IS NULL AND other.project_id=r.project_id))
) AND NOT EXISTS (
    SELECT 1 FROM threads t JOIN projects p ON p.id=t.project_id
    LEFT JOIN worker_branch_claims prior ON prior.thread_id=t.id
    WHERE t.id<>r.thread_id AND t.branch=r.branch
      AND prior.reserved_repo IS NULL AND prior.reserved_path IS NULL
      AND (p.id=r.project_id OR p.github_repo=r.reserved_repo COLLATE NOCASE OR p.repo_path=r.reserved_path)
);

-- Enforce exclusivity even for another writer using the older insert path.
-- Existing duplicates remain stored, but neither worker can publish.
CREATE TRIGGER IF NOT EXISTS unique_cloud_branch AFTER INSERT ON codex_reservations
WHEN NOT EXISTS (SELECT 1 FROM exclusive_worker_branches WHERE thread_id=new.thread_id)
BEGIN SELECT RAISE(ABORT, 'The branch is already reserved'); END;
CREATE TRIGGER IF NOT EXISTS unique_worktree_branch AFTER INSERT ON worktree_reservations
WHEN NOT EXISTS (SELECT 1 FROM exclusive_worker_branches WHERE thread_id=new.thread_id)
BEGIN SELECT RAISE(ABORT, 'The branch is already reserved'); END;
CREATE VIEW IF NOT EXISTS valid_codex_reservations AS
SELECT r.* FROM codex_reservations r
JOIN exclusive_worker_branches owner ON owner.thread_id=r.thread_id
JOIN threads t ON t.id = r.thread_id AND t.project_id = r.project_id
JOIN projects p ON p.id = r.project_id
WHERE t.cloud = 1 AND t.backend = 'codex' AND t.kind = 'worker'
  AND t.account_id = r.account_id AND t.branch = r.branch AND t.base = r.base
  AND t.session_id IS r.session_id AND t.cloud_env IS r.cloud_env
  AND r.reserved_repo = p.github_repo AND r.reserved_path IS p.repo_path
  AND r.base = coalesce(p.base_branch, 'main')
  AND r.cloud_env IS nullif(trim(json_extract(p.worker_tools, '$.codex_cloud_env')), '');

CREATE VIEW IF NOT EXISTS publication_targets AS
SELECT thread_id, project_id, reserved_repo, branch, base, NULL AS worktree, 1 AS cloud
FROM valid_codex_reservations WHERE sent=1 AND length(trim(session_id))>0
UNION ALL
SELECT r.thread_id, r.project_id, r.reserved_repo, r.branch, r.base, r.worktree, 0
FROM worktree_reservations r
JOIN exclusive_worker_branches owner ON owner.thread_id=r.thread_id
JOIN threads t ON t.id=r.thread_id AND t.project_id=r.project_id
JOIN projects p ON p.id=r.project_id
WHERE t.cloud=0 AND t.kind='worker' AND t.branch=r.branch AND t.base=r.base AND t.worktree_path=r.worktree
  AND r.reserved_repo IS p.github_repo AND r.reserved_path IS p.repo_path
  AND r.base=coalesce(p.base_branch,'main');
