-- Independent of timeline caching. A return to the same project or coordinator
-- must not restore the authority of a queued or in-flight scan.
CREATE TABLE IF NOT EXISTS chat_scan_epochs (
    chat_id TEXT PRIMARY KEY REFERENCES chats(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL
);
CREATE TRIGGER IF NOT EXISTS scan_chat_moved AFTER UPDATE OF project_id ON chats
WHEN old.project_id IS NOT new.project_id BEGIN
    INSERT INTO chat_scan_epochs VALUES(new.id, 1)
    ON CONFLICT(chat_id) DO UPDATE SET generation=generation+1;
END;
CREATE TABLE IF NOT EXISTS project_scan_epochs (
    project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL
);
CREATE TRIGGER IF NOT EXISTS scan_coordinator_changed AFTER UPDATE OF coordinator_account_id ON projects
WHEN old.coordinator_account_id IS NOT new.coordinator_account_id BEGIN
    INSERT INTO project_scan_epochs VALUES(new.id, 1)
    ON CONFLICT(project_id) DO UPDATE SET generation=generation+1;
END;

CREATE VIEW IF NOT EXISTS scan_targets AS
WITH sources(kind,id,project_id,generation) AS (
    SELECT 'chat',c.id,c.project_id,coalesce(e.generation,0)
    FROM chats c LEFT JOIN chat_scan_epochs e ON e.chat_id=c.id
    UNION ALL
    SELECT 'thread',id,project_id,0 FROM threads
)
SELECT s.*,coalesce(pe.generation,0) AS coordinator_generation,
       a.id AS account_id,a.kind AS backend,a.name,a.folder
FROM sources s
LEFT JOIN projects p ON p.id=s.project_id
LEFT JOIN project_scan_epochs pe ON pe.project_id=p.id
JOIN accounts a ON a.id=coalesce(
    p.coordinator_account_id,
    CASE WHEN s.kind='chat' THEN (SELECT account_id FROM seats WHERE chat_id=s.id ORDER BY sort,rowid LIMIT 1) END,
    (SELECT id FROM accounts ORDER BY sort,created_at,rowid LIMIT 1)
);

-- This also protects direct writes after unlink or deletion. Scan commits
-- compare the full generation and account in their write transaction.
CREATE TRIGGER IF NOT EXISTS parked_chat_must_belong BEFORE INSERT ON parked
WHEN new.source_kind='chat' AND NOT EXISTS (
    SELECT 1 FROM chats WHERE id=new.source_id AND project_id=new.project_id AND kind='group'
) BEGIN SELECT RAISE(ABORT,'Source chat changed projects'); END;
