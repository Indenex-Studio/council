//! Schema migrations. Each entry runs once, in order, inside a transaction.
//! Tables for later milestones are created now so the data model is fixed early (see docs/PLAN.md §5).

use anyhow::Result;
use rusqlite::Connection;

const MIGRATIONS: &[&str] = &[
    // 1: everything in the plan
    r#"
    CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE accounts(
        id TEXT PRIMARY KEY,
        kind TEXT NOT NULL CHECK(kind IN ('claude','codex')),
        name TEXT NOT NULL,
        folder TEXT,
        sort INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE projects(
        id TEXT PRIMARY KEY, name TEXT NOT NULL, instructions TEXT NOT NULL DEFAULT '',
        repo_path TEXT, github_repo TEXT,
        coordinator_backend TEXT NOT NULL DEFAULT 'claude', coordinator_account_id TEXT,
        default_worker_accounts TEXT NOT NULL DEFAULT '{}', coordinator_prompt TEXT NOT NULL DEFAULT '',
        created_at INTEGER NOT NULL
    );
    CREATE TABLE chats(
        id TEXT PRIMARY KEY, project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
        kind TEXT NOT NULL CHECK(kind IN ('ask','group','project')), title TEXT NOT NULL DEFAULT '',
        created_at INTEGER NOT NULL
    );
    CREATE TABLE seats(
        id TEXT PRIMARY KEY, chat_id TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
        account_id TEXT, backend TEXT NOT NULL, label TEXT NOT NULL, session_id TEXT,
        role TEXT NOT NULL DEFAULT 'seat'
    );
    CREATE TABLE messages(
        id TEXT PRIMARY KEY, chat_id TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
        seat_id TEXT, speaker TEXT NOT NULL, text TEXT NOT NULL, created_at INTEGER NOT NULL,
        trimmed_from_context INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE threads(
        id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        title TEXT NOT NULL, task TEXT NOT NULL, backend TEXT NOT NULL, account_id TEXT,
        profile TEXT NOT NULL, status TEXT NOT NULL, session_id TEXT,
        worktree_path TEXT, branch TEXT, base TEXT, issue INTEGER, pr_url TEXT,
        started_at INTEGER, updated_at INTEGER, last_activity TEXT, created_by TEXT NOT NULL
    );
    CREATE TABLE events(
        id INTEGER PRIMARY KEY AUTOINCREMENT, owner_kind TEXT NOT NULL, owner_id TEXT NOT NULL,
        seq INTEGER NOT NULL, ts INTEGER NOT NULL, raw TEXT NOT NULL, parsed TEXT
    );
    CREATE INDEX events_owner ON events(owner_kind, owner_id, seq);
    CREATE TABLE approvals(
        id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, backend_request_id TEXT NOT NULL,
        summary TEXT NOT NULL, detail TEXT NOT NULL, state TEXT NOT NULL, ts INTEGER NOT NULL
    );
    CREATE TABLE decisions(
        id TEXT PRIMARY KEY, chat_id TEXT NOT NULL, thread_id TEXT, question TEXT NOT NULL,
        options TEXT NOT NULL, recommended INTEGER, answer TEXT, ts INTEGER NOT NULL
    );
    CREATE TABLE artifacts(
        id TEXT PRIMARY KEY, project_id TEXT, title TEXT NOT NULL,
        kind TEXT NOT NULL CHECK(kind IN ('html','md','code','svg','mermaid','csv')), lang TEXT,
        source_kind TEXT NOT NULL, source_id TEXT, author_backend TEXT, created_at INTEGER NOT NULL
    );
    CREATE TABLE artifact_versions(
        artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE, n INTEGER NOT NULL,
        path TEXT NOT NULL, note TEXT, author TEXT, created_at INTEGER NOT NULL,
        PRIMARY KEY(artifact_id, n)
    );
    "#,
    // 2: Ask and group chat details
    r#"
    ALTER TABLE messages ADD COLUMN label TEXT NOT NULL DEFAULT '';
    ALTER TABLE messages ADD COLUMN status TEXT NOT NULL DEFAULT 'done';
    ALTER TABLE messages ADD COLUMN elapsed_ms INTEGER;
    ALTER TABLE messages ADD COLUMN error TEXT;
    ALTER TABLE messages ADD COLUMN exchange INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE chats ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE seats ADD COLUMN sort INTEGER NOT NULL DEFAULT 0;
    CREATE INDEX messages_chat ON messages(chat_id);
    "#,
    // 3: artifact details
    r#"
    ALTER TABLE artifacts ADD COLUMN author_label TEXT NOT NULL DEFAULT '';
    ALTER TABLE artifacts ADD COLUMN chat_id TEXT;
    ALTER TABLE artifacts ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
    "#,
    // 4: projects and worker threads
    r#"
    ALTER TABLE projects ADD COLUMN short TEXT NOT NULL DEFAULT '';
    ALTER TABLE projects ADD COLUMN base_branch TEXT;
    ALTER TABLE projects ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE threads ADD COLUMN number INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE threads ADD COLUMN model TEXT;
    ALTER TABLE threads ADD COLUMN error TEXT;
    ALTER TABLE threads ADD COLUMN plan TEXT;
    ALTER TABLE threads ADD COLUMN extra_allow TEXT NOT NULL DEFAULT '[]';
    CREATE TABLE thread_items(
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        kind TEXT NOT NULL,          -- user | assistant | tool | approval | denied | error | system
        label TEXT NOT NULL DEFAULT '',
        text TEXT NOT NULL DEFAULT '',
        data TEXT,                   -- JSON: tool input/output, approval request
        status TEXT,                 -- tool: running|ok|error; approval: open|approved|denied
        ref TEXT,                    -- CLI's own id (tool_use id, request id, item id)
        created_at INTEGER NOT NULL
    );
    CREATE INDEX thread_items_thread ON thread_items(thread_id);
    "#,
    // 5: which tools a project's workers get
    r#"
    ALTER TABLE projects ADD COLUMN worker_tools TEXT NOT NULL DEFAULT '{}';
    "#,
    // 6: coordinator, second seat, decisions
    r#"
    ALTER TABLE threads ADD COLUMN kind TEXT NOT NULL DEFAULT 'worker';
    ALTER TABLE projects ADD COLUMN reviewer_account_id TEXT;
    ALTER TABLE projects ADD COLUMN both_reply INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE decisions ADD COLUMN project_id TEXT;
    ALTER TABLE decisions ADD COLUMN asked_by TEXT NOT NULL DEFAULT '';
    "#,
    // 7: GitHub board
    r#"
    ALTER TABLE projects ADD COLUMN board TEXT;
    CREATE TABLE board_cache(project_id TEXT PRIMARY KEY, data TEXT NOT NULL, fetched_at INTEGER NOT NULL);
    "#,
    // 8: visuals (concept art, progress shots, finals), graphical workers, sign-off cards with images
    r#"
    CREATE TABLE visuals(
        id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT, kind TEXT NOT NULL CHECK(kind IN ('concept','progress','final')),
        caption TEXT NOT NULL DEFAULT '', file TEXT NOT NULL, mime TEXT NOT NULL,
        by_label TEXT NOT NULL, by_backend TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'new' CHECK(status IN ('new','approved','changes')),
        feedback TEXT, created_at INTEGER NOT NULL
    );
    CREATE INDEX visuals_project ON visuals(project_id, created_at);
    ALTER TABLE threads ADD COLUMN visual INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE decisions ADD COLUMN images TEXT NOT NULL DEFAULT '[]';
    ALTER TABLE decisions ADD COLUMN signoff_for TEXT;
    "#,
    // 9: cloud workers (Codex cloud tasks): no local worktree, a branch on GitHub
    r#"
    ALTER TABLE threads ADD COLUMN cloud INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE threads ADD COLUMN cloud_env TEXT;
    "#,
    // 10: Council Remote: devices the user paired (only a hash of each device's key is kept)
    r#"
    CREATE TABLE remote_devices(
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        key_hash TEXT NOT NULL UNIQUE,
        created_at INTEGER NOT NULL,
        last_seen INTEGER NOT NULL
    );
    "#,
    // 11: the coordinator's own rules, added to Council's prompt (unlike coordinator_prompt, which replaces it)
    r#"
    ALTER TABLE projects ADD COLUMN coordinator_rules TEXT NOT NULL DEFAULT '';
    "#,
    // 12: follow-ups the coordinator schedules for itself
    r#"
    CREATE TABLE followups(
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        due_at INTEGER NOT NULL,
        note TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        fired_at INTEGER
    );
    CREATE INDEX followups_due ON followups(fired_at, due_at);
    "#,
    // 13: Knowledge: decisions, design choices, work done, notes, summaries and the repo's docs, with
    // full-text search
    r#"
    CREATE TABLE knowledge(
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        kind TEXT NOT NULL,
        title TEXT NOT NULL,
        body TEXT NOT NULL,
        tags TEXT NOT NULL DEFAULT '[]',
        source_kind TEXT,
        source_id TEXT,
        source_url TEXT,
        by_label TEXT NOT NULL,
        pinned INTEGER NOT NULL DEFAULT 0,
        dedupe TEXT UNIQUE,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX knowledge_project ON knowledge(project_id, kind, updated_at);
    CREATE TABLE knowledge_files(
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        path TEXT NOT NULL,
        mtime INTEGER NOT NULL,
        PRIMARY KEY(project_id, path)
    );
    CREATE VIRTUAL TABLE knowledge_fts USING fts5(title, body, tags, content='knowledge', content_rowid='rowid', tokenize='porter unicode61');
    CREATE TRIGGER knowledge_ai AFTER INSERT ON knowledge BEGIN
        INSERT INTO knowledge_fts(rowid, title, body, tags) VALUES (new.rowid, new.title, new.body, new.tags);
    END;
    CREATE TRIGGER knowledge_ad AFTER DELETE ON knowledge BEGIN
        INSERT INTO knowledge_fts(knowledge_fts, rowid, title, body, tags) VALUES ('delete', old.rowid, old.title, old.body, old.tags);
    END;
    CREATE TRIGGER knowledge_au AFTER UPDATE ON knowledge BEGIN
        INSERT INTO knowledge_fts(knowledge_fts, rowid, title, body, tags) VALUES ('delete', old.rowid, old.title, old.body, old.tags);
        INSERT INTO knowledge_fts(rowid, title, body, tags) VALUES (new.rowid, new.title, new.body, new.tags);
    END;
    "#,
    // 14: Parking lot: side ideas, tangents and loose ends, caught from conversations or parked by hand
    r#"
    CREATE TABLE parked (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        title TEXT NOT NULL,
        detail TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL DEFAULT 'parked',
        source_kind TEXT,
        source_id TEXT,
        source_item TEXT,
        by_label TEXT NOT NULL DEFAULT '',
        dedupe TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX parked_project ON parked(project_id, status);
    CREATE UNIQUE INDEX parked_dedupe ON parked(project_id, dedupe) WHERE dedupe IS NOT NULL;
    CREATE TABLE park_scans (source_id TEXT PRIMARY KEY, scanned_to INTEGER NOT NULL, scanned_at INTEGER NOT NULL);
    "#,
    // 15: The index: one line per question or topic in any conversation, with a category and tags
    r#"
    CREATE TABLE topics (
        id TEXT PRIMARY KEY,
        project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
        source_kind TEXT NOT NULL,
        source_id TEXT NOT NULL,
        item_id TEXT,
        title TEXT NOT NULL,
        category TEXT NOT NULL DEFAULT 'Other',
        tags TEXT NOT NULL DEFAULT '[]',
        dedupe TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX topics_time ON topics(created_at DESC);
    CREATE INDEX topics_source ON topics(source_id);
    CREATE UNIQUE INDEX topics_dedupe ON topics(source_id, dedupe);
    "#,
    // Recent seat timelines, mirrored user prompts and outstanding actions.
    r#"
    CREATE INDEX timeline_time ON thread_items(thread_id, created_at);
    CREATE INDEX timeline_prompt ON thread_items(thread_id, json_extract(CASE WHEN json_valid(data) THEN data END, '$.chat')) WHERE kind = 'user';
    CREATE INDEX timeline_open ON thread_items(thread_id) WHERE kind = 'approval' AND status = 'open';
    CREATE INDEX messages_running ON messages(chat_id) WHERE status = 'running';
    CREATE INDEX messages_summary ON messages(chat_id) WHERE speaker = 'summary' AND status = 'done';
    CREATE INDEX messages_answered ON messages(chat_id) WHERE speaker = 'seat' AND status = 'done';
    CREATE INDEX decisions_pending ON decisions(project_id, ts) WHERE answer IS NULL;
    "#,
    // Per-conversation validators. In-place changes (including answered approvals and
    // finished replies) count even when neither the last row nor its timestamp changes.
    r#"
    ALTER TABLE threads ADD COLUMN history_rev INTEGER NOT NULL DEFAULT 0;
    CREATE TRIGGER thread_items_rev_insert AFTER INSERT ON thread_items BEGIN
        UPDATE threads SET history_rev = history_rev + 1 WHERE id = new.thread_id;
    END;
    CREATE TRIGGER thread_items_rev_update AFTER UPDATE ON thread_items BEGIN
        UPDATE threads SET history_rev = history_rev + 1 WHERE id IN (old.thread_id, new.thread_id);
    END;
    CREATE TRIGGER thread_items_rev_delete AFTER DELETE ON thread_items BEGIN
        UPDATE threads SET history_rev = history_rev + 1 WHERE id = old.thread_id;
    END;
    ALTER TABLE chats ADD COLUMN history_rev INTEGER NOT NULL DEFAULT 0;
    CREATE TRIGGER messages_rev_insert AFTER INSERT ON messages BEGIN
        UPDATE chats SET history_rev = history_rev + 1 WHERE id = new.chat_id;
    END;
    CREATE TRIGGER messages_rev_update AFTER UPDATE ON messages BEGIN
        UPDATE chats SET history_rev = history_rev + 1 WHERE id IN (old.chat_id, new.chat_id);
    END;
    CREATE TRIGGER messages_rev_delete AFTER DELETE ON messages BEGIN
        UPDATE chats SET history_rev = history_rev + 1 WHERE id = old.chat_id;
    END;
    "#,
    // A thread ID survives worker restarts and project seat account changes.
    "ALTER TABLE threads ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;",
];

pub fn migrate(conn: &Connection) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    // Store the original routing independently of the editable seat settings.
    // Scope the record to its owner so deleting a conversation also removes it.
    conn.execute_batch("CREATE TABLE IF NOT EXISTS send_routes (
        id TEXT PRIMARY KEY,
        project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE,
        chat_id TEXT REFERENCES chats(id) ON DELETE CASCADE,
        route TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS delivery_ref ON thread_items(ref) WHERE kind='user' AND ref IS NOT NULL;")?;
    // A unique index would fail upgrades on databases with old duplicate
    // seats. Protect future inserts without deleting sessions or history.
    conn.execute_batch("CREATE TRIGGER IF NOT EXISTS prevent_duplicate_project_seat
    BEFORE INSERT ON threads WHEN NEW.kind IN ('coordinator','reviewer')
    AND EXISTS (SELECT 1 FROM threads WHERE project_id=NEW.project_id AND kind=NEW.kind)
    BEGIN
        SELECT RAISE(ABORT, 'Project seat already exists');
    END;")?;
    // Invalidate the old launch in the settings transaction itself, even
    // if the user switches back before the seat is next opened.
    conn.execute_batch("CREATE TRIGGER IF NOT EXISTS project_runner_changed
    AFTER UPDATE OF coordinator_account_id, reviewer_account_id ON projects
    WHEN OLD.coordinator_account_id IS NOT NEW.coordinator_account_id
      OR OLD.reviewer_account_id IS NOT NEW.reviewer_account_id BEGIN
        UPDATE threads SET generation=generation+1, session_id=NULL
        WHERE project_id=NEW.id AND (
            (kind='coordinator' AND OLD.coordinator_account_id IS NOT NEW.coordinator_account_id)
            OR (kind='reviewer' AND OLD.reviewer_account_id IS NOT NEW.reviewer_account_id)
        );
    END;")?;
    // Keep only the project-local names necessary to reject stale mentions.
    // Triggers capture the prior name in the same transaction as the change.
    conn.execute_batch("CREATE TABLE IF NOT EXISTS former_reviewers (
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        account_id TEXT NOT NULL, name TEXT NOT NULL,
        PRIMARY KEY(project_id, account_id, name)
    );
    CREATE TRIGGER IF NOT EXISTS reviewer_removed BEFORE DELETE ON accounts BEGIN
        INSERT OR IGNORE INTO former_reviewers
        SELECT id, OLD.id, OLD.name FROM projects WHERE reviewer_account_id=OLD.id;
    END;
    CREATE TRIGGER IF NOT EXISTS reviewer_renamed BEFORE UPDATE OF name ON accounts WHEN OLD.name != NEW.name BEGIN
        INSERT OR IGNORE INTO former_reviewers
        SELECT id, OLD.id, OLD.name FROM projects WHERE reviewer_account_id=OLD.id;
    END;
    CREATE TRIGGER IF NOT EXISTS reviewer_changed BEFORE UPDATE OF reviewer_account_id ON projects
    WHEN OLD.reviewer_account_id IS NOT NEW.reviewer_account_id BEGIN
        INSERT OR IGNORE INTO former_reviewers
        SELECT OLD.id, id, name FROM accounts WHERE id=OLD.reviewer_account_id;
    END;")?;
    // A pre-history deletion leaves only the reviewer ID. Empty is not
    // a valid account name. Keep this marker after clearing or replacing
    // that ID, including on databases with the older reviewer_changed trigger.
    conn.execute_batch("INSERT OR IGNORE INTO former_reviewers
        SELECT p.id, p.reviewer_account_id, '' FROM projects p
        WHERE p.reviewer_account_id IS NOT NULL
          AND NOT EXISTS (SELECT 1 FROM accounts WHERE id=p.reviewer_account_id)
          AND NOT EXISTS (SELECT 1 FROM former_reviewers f
                          WHERE f.project_id=p.id AND f.account_id=p.reviewer_account_id);
    CREATE TRIGGER IF NOT EXISTS legacy_reviewer_changed BEFORE UPDATE OF reviewer_account_id ON projects
    WHEN OLD.reviewer_account_id IS NOT NULL AND OLD.reviewer_account_id IS NOT NEW.reviewer_account_id
      AND NOT EXISTS (SELECT 1 FROM accounts WHERE id=OLD.reviewer_account_id)
      AND NOT EXISTS (SELECT 1 FROM former_reviewers f
                      WHERE f.project_id=OLD.id AND f.account_id=OLD.reviewer_account_id)
    BEGIN
        INSERT OR IGNORE INTO former_reviewers VALUES (OLD.id, OLD.reviewer_account_id, '');
    END;")?;
    // Keep numbered migrations identical to Studio T22 through runner generation.
    // Detect this additive field by capability so either upgrade order works.
    if !conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('seats') WHERE name='generation')", [], |r| r.get::<_, bool>(0))? {
        conn.execute_batch("ALTER TABLE seats ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;")?;
    }
    let has_reply: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('messages') WHERE name = 'reply')",
        [],
        |r| r.get(0),
    )?;
    if !has_reply {
        conn.execute_batch("ALTER TABLE messages ADD COLUMN reply TEXT;")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reply_upgrade_is_independent_of_timeline_version() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        for sql in super::MIGRATIONS {
            c.execute_batch(sql).unwrap();
        }
        let version = (super::MIGRATIONS.len() + 1) as i64;
        c.pragma_update(None, "user_version", version).unwrap();
        super::migrate(&c).unwrap();
        c.prepare("SELECT reply FROM messages").unwrap();
        assert_eq!(c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), version);
    }

    #[test]
    fn legacy_missing_reviewer_is_remembered_across_upgrade_clear_and_reopen() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        for sql in super::MIGRATIONS {
            c.execute_batch(sql).unwrap();
        }
        c.pragma_update(None, "user_version", super::MIGRATIONS.len() as i64).unwrap();
        c.execute_batch("INSERT INTO projects(id, name, created_at, reviewer_account_id)
                         VALUES ('legacy', 'Legacy', 0, 'missing'), ('other', 'Other', 0, NULL);").unwrap();
        super::migrate(&c).unwrap();
        let markers = || c.query_row(
            "SELECT COUNT(*) FROM former_reviewers
             WHERE project_id='legacy' AND account_id='missing' AND name=''", [], |r| r.get::<_, i64>(0),
        ).unwrap();
        assert_eq!(markers(), 1);
        c.execute("UPDATE projects SET reviewer_account_id=NULL WHERE id='legacy'", []).unwrap();
        super::migrate(&c).unwrap();
        assert_eq!(markers(), 1);
        assert_eq!(c.query_row("SELECT COUNT(*) FROM former_reviewers", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }

    #[test]
    fn migrations_are_idempotent() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        super::migrate(&c).unwrap();
        super::migrate(&c).unwrap();
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v as usize, super::MIGRATIONS.len());
    }
}
