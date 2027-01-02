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
    // 23: Before cloud_phase, only Codex could queue. Registration always
    // advanced generation before spawning. Never infer unsent from a
    // missing receipt alone, or replay a queued message on a sent session.
    r#"
    UPDATE threads SET cloud_phase='pending'
      WHERE cloud=1 AND kind='worker' AND backend='codex' AND status='queued'
        AND cloud_phase='' AND generation=0 AND session_id IS NULL
        AND started_at IS NOT NULL AND error IS NULL AND visual=0
        AND profile IN ('edit_in_worktree','edit_and_push')
        AND length(trim(branch))>0 AND length(trim(base))>0
        AND length(trim(account_id))>0 AND length(trim(reserved_repo))>0
        AND NOT EXISTS (SELECT 1 FROM events e WHERE e.owner_kind='thread' AND e.owner_id=threads.id)
        AND NOT EXISTS (SELECT 1 FROM thread_items i WHERE i.thread_id=threads.id
                        AND i.kind IN ('assistant','tool'));
    UPDATE threads SET status='failed', error='Cloud delivery uncertain. Check provider before retrying.'
      WHERE cloud=1 AND status='queued' AND cloud_phase!='pending';
    "#,
    // 24: T186 used 23 for this column and T198 used it for consent.
    // Reconcile both layouts with T191's launch conversion in one transaction.
    "ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;",
    // 25: the Design Studio. The imported files themselves are in the project's folder; what people
    // write is here, so that it is backed up. IF NOT EXISTS: a reconciled 22 or 23 may come by again.
    r#"
    CREATE TABLE IF NOT EXISTS design_projects(
        project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
        enabled INTEGER NOT NULL DEFAULT 0,
        current TEXT
    );
    CREATE TABLE IF NOT EXISTS design_revisions(
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        id TEXT NOT NULL,
        label TEXT NOT NULL,
        imported_at INTEGER NOT NULL,
        files INTEGER NOT NULL,
        bytes INTEGER NOT NULL,
        PRIMARY KEY(project_id, id)
    );
    CREATE TABLE IF NOT EXISTS design_entries(
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        kind TEXT NOT NULL CHECK(kind IN ('note','decision','preset','stage')),
        subject TEXT,
        revision TEXT NOT NULL,
        data TEXT NOT NULL,
        by_name TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS design_entries_project ON design_entries(project_id, created_at);
    "#,
    // 26: the Design Studio's plan board (src/design/plan). GitHub's board holds the cards. These rows hold
    // what Council did with them, cards that are still on their way to GitHub, and which docs go with which.
    r#"
    CREATE TABLE IF NOT EXISTS plan_projects(
        project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
        auto INTEGER NOT NULL DEFAULT 0,
        since INTEGER NOT NULL DEFAULT 0,
        lanes TEXT NOT NULL DEFAULT '{}',
        error TEXT,
        retry_at INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS plan_parts(
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        parent TEXT REFERENCES plan_parts(id) ON DELETE SET NULL,
        kind TEXT NOT NULL,
        title TEXT NOT NULL,
        summary TEXT NOT NULL DEFAULT '',
        by_name TEXT NOT NULL,
        place INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS plan_parts_project ON plan_parts(project_id);
    CREATE TABLE IF NOT EXISTS plan_cards(
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        repo TEXT NOT NULL COLLATE NOCASE,
        number INTEGER,
        title TEXT NOT NULL,
        body TEXT NOT NULL DEFAULT '',
        labels TEXT NOT NULL DEFAULT '[]',
        labelled INTEGER NOT NULL DEFAULT 1,
        thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
        part_id TEXT REFERENCES plan_parts(id) ON DELETE SET NULL,
        by_name TEXT NOT NULL DEFAULT '',
        why TEXT NOT NULL DEFAULT '',
        seen TEXT,
        lane TEXT,
        board TEXT,
        board_column TEXT,
        reason TEXT NOT NULL DEFAULT '',
        tries INTEGER NOT NULL DEFAULT 0,
        retry_at INTEGER NOT NULL DEFAULT 0,
        error TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        UNIQUE(project_id, repo, number)
    );
    CREATE UNIQUE INDEX IF NOT EXISTS plan_cards_thread ON plan_cards(thread_id) WHERE thread_id IS NOT NULL;
    CREATE TABLE IF NOT EXISTS plan_pulls(
        url TEXT PRIMARY KEY,
        state TEXT NOT NULL,
        checked_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS plan_docs(
        artifact_id TEXT PRIMARY KEY REFERENCES artifacts(id) ON DELETE CASCADE,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        part_id TEXT REFERENCES plan_parts(id) ON DELETE SET NULL,
        behind INTEGER
    );
    CREATE TABLE IF NOT EXISTS plan_doc_cards(
        artifact_id TEXT NOT NULL REFERENCES plan_docs(artifact_id) ON DELETE CASCADE,
        number INTEGER NOT NULL,
        PRIMARY KEY(artifact_id, number)
    );
    CREATE TABLE IF NOT EXISTS plan_log(
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        number INTEGER,
        title TEXT NOT NULL,
        text TEXT NOT NULL,
        why TEXT NOT NULL,
        by_name TEXT NOT NULL,
        at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS plan_log_project ON plan_log(project_id, id);
    "#,
    // The worker dashboard looks for reviews in every worker's timeline, each time the plan is read.
    r#"
    CREATE INDEX IF NOT EXISTS timeline_review ON thread_items(thread_id) WHERE kind = 'review';
    "#,
];

pub fn migrate(conn: &Connection) -> Result<()> {
    reconcile_image_preview(conn)?;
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
        let version = i + 1;
        if version == 24 {
            let drafts = tx.table_exists(None, "auto_merge_draft")?;
            if !monitor {
                tx.execute_batch(sql)?;
            }
            if current == 23 && (monitor || drafts) {
                // Both standalone builds skipped T191's conversion. Reuse
                // the exact migration, including the prior-run veto below.
                tx.execute_batch(MIGRATIONS[22])?;
            }
            if drafts {
                // A draft contradicts a first launch regardless of attempt
                // state. Leave T198's consent, drafts and trigger untouched.
                tx.execute("UPDATE threads SET status='failed',cloud_phase='',
                    error='Prior draft found. Check provider before retrying.'
                    WHERE cloud=1 AND status='queued' AND id IN (SELECT worker FROM auto_merge_draft)", [])?;
            }
            // Standalone/interrupted upgrades may already have classified
            // generation-zero rows at 23 despite contradictory outbox data.
            tx.execute(&format!("UPDATE threads SET status='failed',cloud_phase='',
                error='Cloud delivery uncertain. Check provider before retrying.'
                WHERE cloud=1 AND status='queued' AND
                    (cloud_phase!='pending' OR ({}) IS NOT TRUE)", super::projects::UNSENT_LAUNCH), [])?;
        } else {
            tx.execute_batch(sql)?;
        }
        // T191 kept run history outside the numbered schema. A run record
        // contradicts generation zero even if the provider never sent a receipt.
        if matches!(version, 23 | 24) && tx.table_exists(None, "orchestration_runs")? {
            tx.execute("UPDATE threads SET status='failed',cloud_phase='',
                error='Prior cloud run found. Check provider before retrying.'
                WHERE cloud_phase='pending' AND id IN (SELECT id FROM orchestration_runs)", [])?;
        }
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    // Independent of the numbered migrations reserved for cloud recovery.
    conn.execute_batch("CREATE TABLE IF NOT EXISTS worker_devices(
        thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
        device TEXT NOT NULL, host TEXT NOT NULL, repo TEXT NOT NULL
    );")?;
    ensure_image_schema(conn)?;
    ensure_plan_schema(conn)
}

// The unreleased image builds used 20/21 on top of release 19.
// Install Studio's missing 20 atomically and let normal migrations resume.
fn reconcile_image_preview(conn: &Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if matches!(version, 20 | 21) && has_column(conn, "messages", "images")?
        && !has_column(conn, "threads", "reserved_repo")? {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(MIGRATIONS[19])?;
        tx.pragma_update(None, "user_version", 20)?;
        tx.commit()?;
    }
    Ok(())
}

fn has_column(conn: &Connection, table: &str, name: &str) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        [table, name], |row| row.get(0))?)
}

// Additive, independently detectable extension. Keep user_version on the
// Studio migration sequence (23 and 24 belong to cloud recovery).
fn ensure_image_schema(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    if !has_column(&tx, "messages", "images")? {
        tx.execute_batch("ALTER TABLE messages ADD COLUMN images TEXT NOT NULL DEFAULT '[]';")?;
    }
    if !has_column(&tx, "messages", "prompt_id")? {
        tx.execute_batch("ALTER TABLE messages ADD COLUMN prompt_id TEXT;")?;
    }
    for (table, column) in [("visuals", "before_id"), ("visuals", "source"), ("decisions", "looks"), ("decisions", "looks_for")] {
        if !has_column(&tx, table, column)? {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT;"))?;
        }
    }
    tx.execute_batch("
        CREATE TABLE IF NOT EXISTS send_routes(id TEXT PRIMARY KEY, binding BLOB NOT NULL);
        CREATE UNIQUE INDEX IF NOT EXISTS delivery_receipt ON thread_items(ref, thread_id)
            WHERE kind='user' AND ref IS NOT NULL;
        CREATE INDEX IF NOT EXISTS ask_exchange ON messages(chat_id, exchange);
    ")?;
    tx.commit()?;
    Ok(())
}

// Cards in a card, issues that Council closes with their card, and pull requests that no worker made. Columns can't
// be added twice, and the recovery paths above run the numbered migrations again.
fn ensure_plan_schema(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    for (table, column, kind) in [("plan_cards", "under", "INTEGER"), ("plan_cards", "closed", "INTEGER"),
        ("plan_cards", "pull", "INTEGER NOT NULL DEFAULT 0"), ("plan_projects", "outside_at", "INTEGER NOT NULL DEFAULT 0")] {
        if !has_column(&tx, table, column)? {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind};"))?;
        }
    }
    tx.execute_batch("CREATE TABLE IF NOT EXISTS plan_outside(
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        repo TEXT NOT NULL COLLATE NOCASE,
        number INTEGER NOT NULL,
        url TEXT NOT NULL,
        title TEXT NOT NULL,
        state TEXT NOT NULL,
        card INTEGER,
        whole INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY(project_id, repo, number)
    );")?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn image_extension_coexists_with_studio_and_preview_layouts() {
        // 23/24 simulate later cloud slots. This branch must leave their
        // version and columns alone and must never claim either number.
        for (version, preview) in [(20, false), (21, false), (22, false), (23, false),
                                   (24, false), (20, true), (21, true)] {
            let c = rusqlite::Connection::open_in_memory().unwrap();
            let base = if preview { 19 } else { version.min(22) };
            for sql in &super::MIGRATIONS[..base] { c.execute_batch(sql).unwrap(); }
            if version >= 24 { c.execute_batch("ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;").unwrap(); }
            c.execute_batch("INSERT INTO chats(id,kind,created_at) VALUES('c','ask',1);
                INSERT INTO messages(id,chat_id,speaker,text,created_at) VALUES('m','c','user','test',1);").unwrap();
            if preview {
                c.execute_batch("ALTER TABLE messages ADD COLUMN images TEXT NOT NULL DEFAULT '[]';
                    UPDATE messages SET images='[1]';").unwrap();
                if version == 21 {
                    super::ensure_image_schema(&c).unwrap();
                    c.execute_batch("INSERT INTO send_routes VALUES('send-test',X'01')").unwrap();
                }
            }
            c.pragma_update(None, "user_version", version as i64).unwrap();
            super::migrate(&c).unwrap();
            super::migrate(&c).unwrap();
            let v: usize = c.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
            assert_eq!(v, version.max(super::MIGRATIONS.len()));
            for (table, column) in [("threads", "reserved_repo"), ("decisions", "signoff_sha"),
                ("decisions", "concept_workspace"), ("messages", "prompt_id")] {
                assert!(super::has_column(&c, table, column).unwrap());
            }
            assert_eq!(super::has_column(&c, "threads", "cloud_monitor").unwrap(), v >= 24);
            let ids: String = c.query_row("SELECT images FROM messages WHERE id='m'", [], |r| r.get(0)).unwrap();
            assert_eq!(ids, if preview { "[1]" } else { "[]" });
            let routes: usize = c.query_row("SELECT count(*) FROM send_routes", [], |r| r.get(0)).unwrap();
            assert_eq!(routes, usize::from(preview && version == 21));
        }
    }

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
    fn combined_reopen_release_and_pr2() {
        for version in [19usize,22] {
            let tmp=tempfile::tempdir().unwrap();
            let file=tmp.path().join("source.sqlite");
            let c=rusqlite::Connection::open(&file).unwrap();
            for sql in &super::MIGRATIONS[..19] { c.execute_batch(sql).unwrap(); }
            c.pragma_update(None,"user_version",19i64).unwrap();
            c.execute_batch("INSERT INTO projects(id,name,created_at,github_repo) VALUES('p','Test',1,'org/demo');
                INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,branch,base,cloud,session_id,generation,cloud_env,account_id,started_at)
                VALUES('t','p','Worker','test','codex','edit_in_worktree','idle','user','topic','main',1,'original',9,'env','a',1);").unwrap();
            if version==22 {
                for sql in &super::MIGRATIONS[19..22] { c.execute_batch(sql).unwrap(); }
                c.pragma_update(None,"user_version",22i64).unwrap();
                assert_eq!(c.query_row("PRAGMA user_version",[],|r|r.get::<_,usize>(0)).unwrap(),version);
                c.execute_batch("UPDATE projects SET github_repo='org/other' WHERE id='p';").unwrap();
            }
            drop(c);
            for _ in 0..2 {
                let store=crate::store::Store::open(&file).unwrap();
                let t=store.thread("t").unwrap();
                assert_eq!(t.generation,9);
                assert_eq!(t.session_id.as_deref(),Some("original"));
                assert_eq!(t.cloud_env.as_deref(),Some("env"));
                assert!(store.conn().query_row("SELECT reserved_repo='org/demo' AND cloud_phase='sent' AND NOT EXISTS(SELECT 1 FROM orchestration_subscription) FROM threads WHERE id='t'",[],|r|r.get::<_,bool>(0)).unwrap());
            }
        }
    }

    #[test]
    fn cloud_queue_upgrade_only_claims_unsent_codex_once() {
        for version in [19usize, 22, 23] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("old.sqlite");
            let c = rusqlite::Connection::open(&path).unwrap();
            for sql in &super::MIGRATIONS[..19] {
                c.execute_batch(sql).unwrap();
            }
            c.execute_batch(
                "INSERT INTO projects(id,name,github_repo,created_at) VALUES('p','P','org/demo',1);
                INSERT INTO accounts(id,kind,name,created_at) VALUES('a','codex','A',1);",
            )
            .unwrap();
            for id in [
                "unsent", "attempt", "receipt", "missing", "events", "output", "other", "run", "sent", "outbox", "observed",
            ] {
                c.execute(
                    "INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,
                    branch,base,cloud,cloud_env,account_id,started_at) VALUES(?1,'p','T','task','codex',
                    'edit_in_worktree','queued','user',?1,'main',1,'original','a',1)",
                    [id],
                )
                .unwrap();
            }
            c.execute_batch(
                "UPDATE threads SET generation=1 WHERE id='attempt';
                UPDATE threads SET session_id='prior' WHERE id='receipt';
                UPDATE threads SET started_at=NULL WHERE id='missing';
                UPDATE threads SET backend='claude' WHERE id='other';
                INSERT INTO events(owner_kind,owner_id,seq,ts,raw) VALUES('thread','events',1,1,'{}');
                INSERT INTO thread_items(id,thread_id,kind,created_at,status) VALUES('f','outbox','user',1,'cloud_uncertain');
                INSERT INTO thread_items(id,thread_id,kind,created_at) VALUES('i','output','assistant',1);",
            )
            .unwrap();
            crate::orchestration::init(&c).unwrap();
            c.execute("INSERT INTO orchestration_runs(id) VALUES('run')", [])
                .unwrap();
            if version >= 22 {
                for sql in &super::MIGRATIONS[19..22] {
                    c.execute_batch(sql).unwrap();
                }
                c.execute("UPDATE threads SET cloud_phase='sent' WHERE id='sent'", [])
                    .unwrap();
            } else {
                c.execute("UPDATE threads SET generation=2 WHERE id='sent'", [])
                    .unwrap();
            }
            if version == 23 {
                c.execute_batch("ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;
                    UPDATE threads SET cloud_monitor='{}' WHERE id='observed';").unwrap();
            } else {
                c.execute("UPDATE threads SET generation=2 WHERE id='observed'", []).unwrap();
            }
            c.pragma_update(None, "user_version", version as i64).unwrap();
            drop(c);
            for _ in 0..2 {
                let opened = crate::store::Store::open(&path).unwrap();
                let queued = opened.queued_threads().unwrap();
                assert_eq!(queued.len(), 1);
                assert_eq!(queued[0].id, "unsent");
                assert_eq!(opened.cloud_head("outbox").unwrap().unwrap().id, "f");
            }
            let store = crate::store::Store::open(&path).unwrap();
            let peer = crate::store::Store::open(&path).unwrap();
            for id in [
                "attempt", "receipt", "missing", "events", "output", "other", "run", "sent", "outbox", "observed",
            ] {
                assert_eq!(peer.thread(id).unwrap().status, "failed");
                assert!(store.claim_cloud_queue(id).unwrap().is_none(), "{id}");
            }
            let gate = std::sync::Barrier::new(2);
            let claim = |s: &crate::store::Store| {
                gate.wait();
                s.claim_cloud_queue("unsent").unwrap()
            };
            let mut winners = std::thread::scope(|scope| {
                let a = scope.spawn(|| claim(&store));
                let b = claim(&peer);
                [a.join().unwrap(), b].into_iter().flatten().collect::<Vec<_>>()
            });
            assert_eq!(winners.len(), 1);
            let t = winners.pop().unwrap();
            assert_eq!(t.cloud_env.as_deref(), Some("original"));
            assert!(peer.claim_cloud_queue("unsent").unwrap().is_none());
            assert!(store.begin_codex_run(&t.id, "a", 0, false).is_err());
            store.begin_codex_run(&t.id, "a", 0, true).unwrap();
            drop((store, peer));
            let reopened = crate::store::Store::open(&path).unwrap();
            reopened.mark_threads_interrupted().unwrap();
            assert_eq!(reopened.thread("unsent").unwrap().status, "failed");
            assert!(reopened.claim_cloud_queue("unsent").unwrap().is_none());
            assert!(reopened.begin_codex_run("unsent", "a", 1, true).is_err());
        }
    }

    #[test]
    fn combined_cloud_monitor_upgrade_paths() {
        use crate::store::Store;
        // Standalone 20 had only the monitor. Versions 21 and 22 may be
        // interrupted upgrades with that column before the ownership fields.
        for (version, monitor) in [
            (19, false), (20, false), (21, false), (22, false),
            (20, true), (21, true), (22, true), (23, true),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("monitor.sqlite");
            let c = rusqlite::Connection::open(&path).unwrap();
            for sql in &super::MIGRATIONS[..19] {
                c.execute_batch(sql).unwrap();
            }
            c.execute_batch("
                INSERT INTO projects(id,name,created_at,github_repo) VALUES ('p','P',1,'org/demo');
                INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,
                                    branch,base,cloud,session_id,generation,account_id,cloud_env,started_at)
                    VALUES ('t','p','T','Test','codex','edit_in_worktree','working','user',
                            'topic','main',1,'fixture',7,'a','original',1);
            ").unwrap();
            let observation = r#"{"state":"stale","last_activity":1234,"warned":true,"future":17}"#;
            if monitor && version < 23 {
                c.execute_batch("ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;").unwrap();
            }
            if !(monitor && version == 20) {
                for sql in &super::MIGRATIONS[19..version.min(22)] {
                    c.execute_batch(sql).unwrap();
                }
            }
            if version == 23 {
                // T186 added the column *after* Studio's 20–22.
                c.execute_batch("ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;").unwrap();
            }
            if monitor {
                c.execute("UPDATE threads SET cloud_monitor=?1", [observation]).unwrap();
                c.execute_batch(r#"
                    INSERT INTO thread_items(id,thread_id,kind,status,text,created_at,data)
                    VALUES ('z','t','user','cloud_sending','first',4,'{"session":"fixture","account":"a","env":"original"}'),
                           ('a','t','user','cloud_queued','second',3,'{"session":"fixture","account":"a","env":"original"}');
                "#).unwrap();
            }
            c.pragma_update(None, "user_version", version as i64).unwrap();
            drop(c);

            for pass in 0..2 {
                let store = Store::open(&path).unwrap();
                let t = store.thread("t").unwrap();
                assert_eq!(t.generation, 7);
                assert_eq!(t.session_id.as_deref(), Some("fixture"));
                assert_eq!(t.cloud_env.as_deref(), Some("original"));
                assert_eq!(t.cloud_monitor.and_then(|m| m.last_activity), monitor.then_some(1234));
                {
                    let c = store.conn();
                    assert_eq!(c.query_row("PRAGMA user_version", [], |r| r.get::<_, usize>(0)).unwrap(), super::MIGRATIONS.len());
                    c.prepare("SELECT signoff_sha, concept_workspace FROM decisions").unwrap();
                    let saved = c.query_row("SELECT cloud_monitor FROM threads WHERE id='t'
                        AND reserved_repo='org/demo' AND cloud_phase='sent'",
                        [], |r| r.get::<_, Option<String>>(0)).unwrap();
                    assert_eq!(saved.as_deref(), monitor.then_some(observation));
                }
                if pass == 0 && monitor {
                    assert_eq!(store.cloud_head("t").unwrap().unwrap().status.as_deref(), Some("cloud_sending"));
                }
                let interrupted = store.mark_threads_interrupted().unwrap();
                assert_eq!(interrupted.len(), usize::from(pass == 0));
                if monitor {
                    let rows = store.timeline("t", 1, false, None).unwrap().0;
                    assert_eq!(rows.iter().map(|i| (i.id.as_str(), i.text.as_str(), i.status.as_deref())).collect::<Vec<_>>(),
                        [("z", "first", Some("cloud_uncertain")), ("a", "second", Some("cloud_pending"))]);
                    assert_eq!(store.cloud_head("t").unwrap().unwrap().id, "z");
                    assert!(store.cloud_transition("t", 7, "a", "cloud_pending", "cloud_queued").is_err());
                }
            }
        }
    }

    #[test]
    fn t191_v23_keeps_native_launch_reservations_and_evidence() {
        use crate::store::Store;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("orchestration.sqlite");
        let c = rusqlite::Connection::open(&path).unwrap();
        for sql in &super::MIGRATIONS[..23] {
            c.execute_batch(sql).unwrap();
        }
        crate::orchestration::init(&c).unwrap();
        c.execute_batch("
            INSERT INTO projects(id,name,github_repo,repo_path,created_at) VALUES('p','P','org/repo','/source',1);
            INSERT INTO accounts(id,kind,name,created_at) VALUES('a','codex','A',1),('b','claude','B',1);
            INSERT INTO threads(id,project_id,title,task,backend,account_id,profile,status,created_by,
                branch,base,cloud,cloud_env,reserved_repo,reserved_path,cloud_phase)
            VALUES ('code','p','C','first','codex','a','edit_in_worktree','queued','user',
                    'codex/c','main',1,'env','org/repo','/source','pending'),
                   ('web','p','W','second','claude','b','edit_in_worktree','queued','user',
                    'claude/w','main',1,NULL,'org/repo','/source','pending'),
                   ('prior','p','R','third','codex','a','edit_in_worktree','idle','user',
                    'codex/r','main',1,'env','org/repo','/source','sent');
            UPDATE threads SET generation=3,session_id='remote',started_at=1 WHERE id='prior';
            INSERT INTO thread_items(id,thread_id,kind,text,created_at)
                SELECT id,id,'user',task,1 FROM threads WHERE status='queued';
            INSERT INTO orchestration_tasks(id,body,attempts) VALUES('code',json_object('priority',4),2);
            INSERT INTO orchestration_runs VALUES('prior',3,'p','a','codex',json_object('confirmed_model','fixture'));
            INSERT INTO orchestration_subscription VALUES('a','codex','fixture','cloud',0,9000,1);
            PRAGMA user_version=23;
        ").unwrap();
        drop(c);
        for _ in 0..2 {
            let store = Store::open(&path).unwrap();
            assert_eq!(store.queued_threads().unwrap().len(), 2);
            for (id, branch) in [("code", "codex/c"), ("web", "claude/w")] {
                let t = store.thread(id).unwrap();
                assert_eq!(t.branch.as_deref(), Some(branch));
                assert!(t.started_at.is_none() && t.cloud_monitor.is_none());
                assert_eq!(store.items(id, None).unwrap().len(), 1);
                store.check_worker_target(&t, Some("org/repo")).unwrap();
                assert!(store.cloud_head(id).unwrap().is_none());
            }
            let c = store.conn();
            assert!(c.query_row("SELECT (SELECT count(*) FROM threads WHERE cloud_phase='pending')=2
                AND EXISTS(SELECT 1 FROM orchestration_tasks WHERE id='code' AND attempts=2 AND json_extract(body,'$.priority')=4)
                AND EXISTS(SELECT 1 FROM orchestration_runs WHERE id='prior' AND generation=3 AND json_extract(body,'$.confirmed_model')='fixture')
                AND EXISTS(SELECT 1 FROM orchestration_subscription WHERE model='fixture' AND expires=9000)",
                [], |r| r.get::<_, bool>(0)).unwrap());
            assert!(c.execute("UPDATE threads SET branch='other' WHERE id='web'", []).is_err());
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.claim_cloud_queue("code").unwrap().unwrap().cloud_env.as_deref(), Some("env"));
        assert_eq!(store.claim_cloud_queue("web").unwrap().unwrap().backend, "claude");
    }

    // Standalone v23 from 66b0e94f. Only synthetic fixtures create these objects.
    const T198_V23: &str = "
        CREATE TABLE auto_merge_consent(
            project TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
            epoch TEXT UNIQUE NOT NULL
        );
        CREATE TRIGGER reset_auto_merge AFTER UPDATE OF github_repo, base_branch, repo_path ON projects
        WHEN OLD.github_repo IS NOT NEW.github_repo OR OLD.base_branch IS NOT NEW.base_branch
            OR OLD.repo_path IS NOT NEW.repo_path
        BEGIN DELETE FROM auto_merge_consent WHERE project=NEW.id; END;
        CREATE TABLE auto_merge_draft(
            worker TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            epoch TEXT NOT NULL REFERENCES auto_merge_consent(epoch) ON DELETE CASCADE,
            url TEXT NOT NULL, sha TEXT NOT NULL, review TEXT NOT NULL, signoff TEXT,
            attempted INTEGER NOT NULL DEFAULT 0
        );
    ";

    #[test]
    fn t198_v23_keeps_consent_and_drafts_inert_across_reopens() {
        use crate::store::Store;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("consent.sqlite");
        let c = rusqlite::Connection::open(&path).unwrap();
        for sql in &super::MIGRATIONS[..22] {
            c.execute_batch(sql).unwrap();
        }
        c.execute_batch(T198_V23).unwrap();
        c.execute_batch("
            PRAGMA user_version=23;
            INSERT INTO projects(id,name,github_repo,created_at)
                VALUES('p','P','org/repo',1),('other','Other','org/other',1);
            INSERT INTO accounts(id,kind,name,created_at) VALUES('a','codex','A',1);
            INSERT INTO threads(id,project_id,title,task,backend,account_id,profile,status,created_by,
                                branch,base,cloud,reserved_repo,started_at)
                SELECT value,'p','T','work','codex','a','edit_in_worktree','queued','user',
                       value,'main',1,'org/repo',1
                FROM json_each(json_array('unsent','attempt','draft','published'));
            UPDATE threads SET generation=1 WHERE id='attempt';
            UPDATE threads SET generation=3,session_id='remote',status='idle',cloud_phase='sent',
                pr_url='pr2' WHERE id='published';
            INSERT INTO auto_merge_consent VALUES('p','epoch');
            INSERT INTO auto_merge_draft VALUES
                ('draft','epoch','pr1','sha1','review1',NULL,0),
                ('published','epoch','pr2','sha2','review2','signoff',1);
        ").unwrap();
        drop(c);
        for _ in 0..2 {
            let store = Store::open(&path).unwrap();
            assert!(store.mark_threads_interrupted().unwrap().is_empty());
            let queued = store.queued_threads().unwrap();
            assert_eq!(queued.len(), 1);
            assert_eq!(queued[0].id, "unsent");
            assert!(queued[0].cloud_monitor.is_none());
            for id in ["attempt", "draft"] {
                assert_eq!(store.thread(id).unwrap().status, "failed");
                assert!(store.claim_cloud_queue(id).unwrap().is_none());
            }
            let published = store.thread("published").unwrap();
            assert_eq!(published.pr_url.as_deref(), Some("pr2"));
            assert!(store.items("published", None).unwrap().is_empty());
            assert!(store.cloud_head("published").unwrap().is_none());
            let c = store.conn();
            assert_eq!(c.query_row("PRAGMA user_version", [], |r| r.get::<_, usize>(0)).unwrap(), super::MIGRATIONS.len());
            assert!(c.query_row("SELECT
                (SELECT count(*) FROM auto_merge_consent)=1
                AND EXISTS(SELECT 1 FROM auto_merge_consent WHERE project='p' AND epoch='epoch')
                AND (SELECT count(*) FROM auto_merge_draft)=2
                AND EXISTS(SELECT 1 FROM auto_merge_draft WHERE worker='draft' AND epoch='epoch'
                    AND url='pr1' AND sha='sha1' AND review='review1' AND signoff IS NULL AND attempted=0)
                AND EXISTS(SELECT 1 FROM auto_merge_draft WHERE worker='published' AND epoch='epoch'
                    AND url='pr2' AND sha='sha2' AND review='review2' AND signoff='signoff' AND attempted=1)
                AND EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='reset_auto_merge')
                AND NOT EXISTS(SELECT 1 FROM pragma_foreign_key_check)
                AND NOT EXISTS(SELECT 1 FROM orchestration_runs)",
                [], |r| r.get::<_, bool>(0)).unwrap());
        }
        let store = Store::open(&path).unwrap();
        assert!(store.claim_cloud_queue("unsent").unwrap().is_some());
        assert!(store.claim_cloud_queue("unsent").unwrap().is_none());
    }

    #[test]
    fn interrupted_v24_rolls_back_before_retrying_each_v23_layout() {
        use crate::store::Store;
        for (sql, monitor, phase) in [
            (super::MIGRATIONS[22], false, "pending"),
            ("ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;", true, ""),
            (T198_V23, false, ""),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("interrupted.sqlite");
            let c = rusqlite::Connection::open(&path).unwrap();
            for sql in &super::MIGRATIONS[..22] {
                c.execute_batch(sql).unwrap();
            }
            c.execute_batch(sql).unwrap();
            c.execute_batch("
                INSERT INTO projects(id,name,github_repo,created_at) VALUES('p','P','org/demo',1);
                INSERT INTO threads(id,project_id,title,task,backend,account_id,profile,status,created_by,
                    branch,base,cloud,reserved_repo,started_at)
                VALUES ('ok','p','T','task','codex','a','edit_in_worktree','queued','user',
                        'codex/ok','main',1,'org/demo',1),
                       ('bad','p','T','task','codex','a','edit_in_worktree','queued','user',
                        'codex/bad','main',1,'org/demo',1);
                UPDATE threads SET generation=1 WHERE id='bad';
                CREATE TRIGGER interrupt BEFORE UPDATE OF status ON threads WHEN NEW.status='failed'
                    BEGIN SELECT RAISE(ABORT,'simulated interruption'); END;
                PRAGMA user_version=23;
            ").unwrap();
            c.execute("UPDATE threads SET cloud_phase=?", [phase]).unwrap();
            drop(c);
            let err = Store::open(&path).err().expect("injected failure");
            assert!(err.to_string().contains("simulated interruption"));
            let c = rusqlite::Connection::open(&path).unwrap();
            assert_eq!(c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 23);
            assert_eq!(c.query_row("SELECT count(*) FROM pragma_table_info('threads') WHERE name='cloud_monitor'",
                [], |r| r.get::<_, usize>(0)).unwrap(), usize::from(monitor));
            assert_eq!(c.query_row("SELECT cloud_phase FROM threads WHERE id='ok'",
                [], |r| r.get::<_, String>(0)).unwrap(), phase);
            c.execute_batch("DROP TRIGGER interrupt;").unwrap();
            drop(c);
            for _ in 0..2 {
                let store = Store::open(&path).unwrap();
                assert_eq!(store.thread("bad").unwrap().status, "failed");
                assert!(store.claim_cloud_queue("bad").unwrap().is_none());
                assert_eq!(store.thread("ok").unwrap().status, "queued");
            }
        }
    }

    #[test]
    fn v24_gains_the_design_tables_and_keeps_its_projects() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.pragma_update(None, "foreign_keys", "ON").unwrap();
        for sql in &super::MIGRATIONS[..24] { c.execute_batch(sql).unwrap(); }
        c.execute_batch("INSERT INTO projects(id,name,created_at) VALUES('p','P',1); PRAGMA user_version=24;").unwrap();
        super::migrate(&c).unwrap();
        c.execute_batch("INSERT INTO design_projects(project_id) VALUES('p');
            INSERT INTO design_revisions VALUES('p','r','R',1,1,1);
            INSERT INTO design_entries VALUES('e','p','decision',NULL,'r','{}','U',1,1);").unwrap();
        // A database put back to 24 with its tables in place, as the recovery paths above do.
        c.pragma_update(None, "user_version", 24i64).unwrap();
        super::migrate(&c).unwrap();
        let count = || c.query_row("SELECT (SELECT count(*) FROM design_projects) + (SELECT count(*) FROM design_revisions)
            + (SELECT count(*) FROM design_entries)", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count(), 3);
        c.execute("DELETE FROM projects WHERE id='p'", []).unwrap();
        assert_eq!(count(), 0);
    }

    #[test]
    fn migrations_are_idempotent() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        super::migrate(&c).unwrap();
        super::migrate(&c).unwrap();
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v as usize, super::MIGRATIONS.len());
        assert!(!c.table_exists(None, "auto_merge_consent").unwrap());
        assert!(!c.table_exists(None, "auto_merge_draft").unwrap());
    }
}
