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
    // A chat can move away and back while the client is awaiting a post.
    r#"
    ALTER TABLE chats ADD COLUMN association_generation INTEGER NOT NULL DEFAULT 0;
    CREATE TRIGGER chat_association_changed AFTER UPDATE OF project_id ON chats
    WHEN old.project_id IS NOT new.project_id BEGIN
        UPDATE chats SET association_generation = association_generation + 1 WHERE id = new.id;
    END;
    "#,
    // 20: Snapshot branch ownership independently of editable project settings.
    r#"
    ALTER TABLE threads ADD COLUMN reserved_repo TEXT COLLATE NOCASE;
    ALTER TABLE threads ADD COLUMN reserved_path TEXT;
    ALTER TABLE threads ADD COLUMN cloud_phase TEXT NOT NULL DEFAULT '';
    UPDATE threads SET
        reserved_repo=CASE WHEN cloud=1 AND backend='claude' AND instr(cloud_env,'@')>1
            THEN substr(cloud_env,1,instr(cloud_env,'@')-1)
            ELSE (SELECT github_repo FROM projects WHERE id=threads.project_id) END,
        reserved_path=(SELECT repo_path FROM projects WHERE id=threads.project_id),
        cloud_phase=CASE WHEN cloud=1 AND length(session_id)>0 AND length(base)>0
            THEN 'sent' ELSE '' END
        WHERE branch IS NOT NULL;
    CREATE INDEX threads_branch_owner ON threads(branch, reserved_repo);
    CREATE TRIGGER immutable_worker_branch BEFORE UPDATE OF branch, base, reserved_repo, reserved_path ON threads
    WHEN OLD.branch IS NOT NULL AND (NEW.branch IS NOT OLD.branch OR NEW.base IS NOT OLD.base
        OR NEW.reserved_repo IS NOT OLD.reserved_repo OR NEW.reserved_path IS NOT OLD.reserved_path)
    BEGIN SELECT RAISE(ABORT,'Cannot change a reserved worker branch'); END;
    "#,
    // 21: Existing unpinned visual requests expire without granting approval.
    "ALTER TABLE decisions ADD COLUMN signoff_sha TEXT;",
    // 22: Only explicitly scoped scratch requests may lack a commit.
    "ALTER TABLE decisions ADD COLUMN concept_workspace TEXT;",
    // 23: Persist Codex provider observations independently of local activity.
    "ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;",
];

pub fn migrate(conn: &Connection) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    // Standalone monitoring builds used slot 20 before branch reservations.
    // An interrupted upgrade can also have the monitor column at 21 or 22.
    let has = |name: &str| conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('threads') WHERE name=?1)",
        [name], |r| r.get::<_, bool>(0),
    );
    let monitor = has("cloud_monitor")?;
    let start = if current == 20 && monitor && !has("reserved_repo")? {
        19 // first missing entry is PR #2 migration 20
    } else {
        current as usize
    };
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(start) {
        let tx = conn.unchecked_transaction()?;
        if i != 22 || !monitor {
            tx.execute_batch(sql)?;
        }
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn upgrade_from_0_1_45_preserves_history_and_tracks_in_place_edits() {
        const PREVIOUS: usize = 15;
        let c = rusqlite::Connection::open_in_memory().unwrap();
        for sql in &super::MIGRATIONS[..PREVIOUS] {
            c.execute_batch(sql).unwrap();
        }
        c.pragma_update(None, "user_version", PREVIOUS as i64).unwrap();
        c.execute_batch("
            INSERT INTO projects(id, name, created_at) VALUES ('p', 'Project', 1);
            INSERT INTO threads(id, project_id, title, task, backend, profile, status, created_by)
                VALUES ('t', 'p', 'Worker', 'Test', 'codex', 'read_only', 'working', 'user');
            INSERT INTO thread_items(id, thread_id, kind, status, text, created_at)
                VALUES ('a', 't', 'approval', 'open', 'Review', 1);
            INSERT INTO chats(id, project_id, kind, created_at) VALUES ('c', 'p', 'group', 1);
            INSERT INTO messages(id, chat_id, speaker, text, status, created_at)
                VALUES ('m', 'c', 'seat', 'Partial', 'running', 1);
        ").unwrap();
        super::migrate(&c).unwrap();
        let revisions = || c.query_row(
            "SELECT t.history_rev, c.history_rev FROM threads t, chats c WHERE t.id='t' AND c.id='c'",
            [], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        ).unwrap();
        assert_eq!(revisions(), (0, 0));
        assert_eq!(c.execute("UPDATE thread_items SET status='approved' WHERE id='a' AND status='open' AND text='Review'", []).unwrap(), 1);
        assert_eq!(revisions(), (1, 0));
        assert_eq!(c.execute("UPDATE messages SET status='done' WHERE id='m' AND status='running' AND text='Partial'", []).unwrap(), 1);
        super::migrate(&c).unwrap();
        assert_eq!(revisions(), (1, 1));
    }

    #[test]
    fn upgrade_from_0_1_46_keeps_performance_state_and_pins_existing_workers() {
        const RELEASE: usize = 19;
        let c = rusqlite::Connection::open_in_memory().unwrap();
        for sql in &super::MIGRATIONS[..RELEASE] {
            c.execute_batch(sql).unwrap();
        }
        c.pragma_update(None, "user_version", RELEASE as i64).unwrap();
        c.execute_batch("
            INSERT INTO projects(id, name, created_at, repo_path, github_repo)
                VALUES ('p', 'Project', 1, '/original', 'org/repo');
            INSERT INTO threads(id, project_id, title, task, backend, profile, status, created_by,
                                branch, base, cloud, session_id, generation)
                VALUES ('t', 'p', 'Worker', 'Test', 'codex', 'edit_in_worktree', 'idle', 'user',
                        'topic', 'main', 1, 'cloud-id', 9);
            INSERT INTO thread_items(id, thread_id, kind, status, text, created_at)
                VALUES ('a', 't', 'review', 'passed', 'Review', 1);
            INSERT INTO decisions(id, chat_id, project_id, thread_id, question, options, ts, signoff_for)
                VALUES ('d', 'c', 'p', 't', 'Approve?', '[]', 1, 't');
        ").unwrap();
        super::migrate(&c).unwrap();
        super::migrate(&c).unwrap();
        c.execute_batch("
            UPDATE projects SET repo_path='/new', github_repo='org/other' WHERE id='p';
            UPDATE thread_items SET status='stale' WHERE id='a';
        ").unwrap();
        assert!(c.query_row("SELECT generation=9 AND history_rev=2 AND reserved_repo='org/repo'
            AND reserved_path='/original' AND cloud_phase='sent' AND session_id='cloud-id'
            FROM threads WHERE id='t'", [], |r| r.get::<_, bool>(0)).unwrap());
        assert!(c.execute("UPDATE threads SET branch='changed' WHERE id='t'", []).is_err());
        assert!(c.query_row("SELECT signoff_sha IS NULL AND concept_workspace IS NULL
            FROM decisions WHERE id='d'", [], |r| r.get::<_, bool>(0)).unwrap());
    }

    #[test]
    fn combined_cloud_monitor_upgrade_paths() {
        // Before integration there were two builds with version 20. A
        // monitor column at 21/22 represents an interrupted upgrade.
        for (version, monitor) in [(19, false), (20, false), (21, false), (22, false),
                                   (20, true), (21, true), (22, true)] {
            let c = rusqlite::Connection::open_in_memory().unwrap();
            for sql in &super::MIGRATIONS[..19] {
                c.execute_batch(sql).unwrap();
            }
            c.execute_batch("
                INSERT INTO projects(id,name,created_at,github_repo) VALUES ('p','P',1,'org/demo');
                INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,branch,base,cloud,session_id,generation)
                    VALUES ('t','p','T','Test','codex','edit_in_worktree','working','user','topic','main',1,'fixture',7);
                INSERT INTO thread_items(id,thread_id,kind,status,text,created_at)
                    VALUES ('q','t','user','cloud_pending','Keep me',2);
            ").unwrap();
            if monitor {
                c.execute_batch("ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;
                    UPDATE threads SET cloud_monitor=json_object('last_activity',1234,'warned',1);").unwrap();
            }
            if !(monitor && version == 20) {
                for sql in &super::MIGRATIONS[19..version] {
                    c.execute_batch(sql).unwrap();
                }
            }
            c.pragma_update(None, "user_version", version as i64).unwrap();
            super::migrate(&c).unwrap();
            super::migrate(&c).unwrap();
            assert_eq!(c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 23);
            assert!(c.query_row("SELECT generation=7 AND reserved_repo='org/demo' AND cloud_phase='sent'
                AND session_id='fixture' FROM threads WHERE id='t'", [], |r| r.get::<_, bool>(0)).unwrap());
            let progress = c.query_row("SELECT json_extract(cloud_monitor,'$.last_activity') FROM threads",
                [], |r| r.get::<_, Option<i64>>(0)).unwrap();
            assert_eq!(progress, monitor.then_some(1234));
            assert!(c.query_row("SELECT status='cloud_pending' AND text='Keep me' FROM thread_items WHERE id='q'",
                [], |r| r.get::<_, bool>(0)).unwrap());
            c.prepare("SELECT signoff_sha, concept_workspace FROM decisions").unwrap();
        }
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
