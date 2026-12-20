//! Read-only inventory of possible orphans in chat-images. A result describes
//! one snapshot only. It is never authorization to remove a file.
//!
//! T234 has no persistent draft or transfer registry. Until every desktop and
//! Remote composer and every in-flight upload/send can be accounted for, the
//! caller must report unknown coverage (None).

use anyhow::{ensure, Context, Result};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

#[derive(PartialEq, Eq)]
pub(crate) struct LiveReferences {
    /// Advance on every change, even if a send starts and finishes between reads.
    pub revision: u64,
    pub drafts: Vec<String>,
    pub sends: Vec<String>,
    /// Paths already handed to a Prompt. An upload without an ID is unknown.
    pub transfers: Vec<PathBuf>,
}

// Image support and orchestration both added tables outside user_version.
// Stop on unreviewed layouts, including additive tables or columns. Missing
// reference sources also fail when preparing the queries below.
const UNKNOWN_SCHEMA: &str = r#"
    SELECT (SELECT user_version FROM pragma_user_version) != 24 OR EXISTS (
        SELECT 1 FROM pragma_table_list
        WHERE schema='main' AND name NOT GLOB 'sqlite_*' AND type!='shadow'
          AND (type='view' OR (name, ncol) NOT IN (
            ('messages',14), ('thread_items',9), ('decisions',14), ('visuals',12),
            ('send_routes',2), ('chats',8), ('seats',8), ('threads',33),
            ('meta',2), ('accounts',6), ('projects',18), ('events',7), ('approvals',7),
            ('artifacts',12), ('artifact_versions',6), ('board_cache',3),
            ('remote_devices',5), ('worker_devices',4), ('followups',6),
            ('knowledge',14), ('knowledge_files',3), ('knowledge_fts',5),
            ('parked',12), ('park_scans',3), ('topics',11),
            ('orchestration_policy',2), ('orchestration_subscription',7),
            ('orchestration_capabilities',5), ('orchestration_managed',1),
            ('orchestration_runs',6), ('orchestration_models',3),
            ('orchestration_tasks',3), ('orchestration_usage',2)
          ))
    )
"#;

// Attempt::bind records only a digest. A route without history may be in
// between bind and deliver. Ask replies point to the prompt, with an
// unambiguous exchange as the only legacy fallback (Store::ask_prompt).
const UNRESOLVED_RECEIPT: &str = r#"
    SELECT EXISTS (
        SELECT 1 FROM main.send_routes s
        WHERE typeof(s.binding)!='blob' OR length(s.binding)!=32 OR (
            NOT EXISTS (SELECT 1 FROM main.messages WHERE id=s.id AND speaker='user')
            AND NOT EXISTS (SELECT 1 FROM main.thread_items WHERE kind='user' AND ref=s.id)
        )
    ) OR EXISTS (
        SELECT 1 FROM main.messages m LEFT JOIN main.chats c ON c.id=m.chat_id
        WHERE c.id IS NULL OR (
            (m.prompt_id IS NOT NULL OR (c.kind='ask' AND m.speaker='seat'))
            AND 1 != (SELECT count(*) FROM main.messages p
                      WHERE p.chat_id=m.chat_id AND p.exchange=m.exchange AND p.speaker='user'
                        AND (m.prompt_id IS NULL OR p.id=m.prompt_id))
        )
    )
"#;

// NULL data is normal for text-only worker prompts. Object keys are checked
// before extraction so a new payload shape or duplicate "images" cannot be
// silently treated as an empty list. SQLite JSON functions can accept the
// prefix before a raw NUL. Reject it explicitly in every JSON source.
const UNKNOWN_ITEM: &str = r#"
    SELECT EXISTS (
        SELECT 1 FROM main.thread_items i
        WHERE kind NOT IN ('user','image','signoff','assistant','tool','approval',
                           'denied','error','system','review','note')
           OR (data IS NOT NULL AND (typeof(data)!='text' OR instr(data,char(0))>0
                                     OR NOT json_valid(data) OR json_type(data)!='object'))
           OR (kind='signoff' AND coalesce(json_array_length(data,'$.images'),0)=0)
           OR (kind='image' AND json_type(data,'$.visual') IS NOT 'text')
           OR (kind='user' AND data IS NOT NULL
               AND json_type(data,'$.images') IS NULL
               AND json_type(data,'$.chat') IS NOT 'text'
               AND json_type(data,'$.session') IS NOT 'text')
           OR (kind='user' AND data IS NOT NULL AND EXISTS (
               SELECT 1 FROM json_each(i.data)
               WHERE key NOT IN ('images','chat','delivery','session','account','env')
                  OR (key='env' AND type NOT IN ('text','null'))
                  OR (key IN ('chat','session','account') AND type!='text')
                  OR (key='delivery' AND type!='object')
           ))
           OR EXISTS (
               SELECT 1 FROM json_each(i.data,'$.delivery')
               WHERE key NOT IN ('coordinator','reviewer') OR type!='text'
           )
           OR EXISTS (
               SELECT 1 FROM json_each(i.data) GROUP BY key
               HAVING count(*)>1 OR key NOT IN (
                   'images','visual','chat','delivery','session','account','env',
                   'kind','mime','decision','approved','branch','commit','concept_only',
                   'final','input','output','tool','error','quiet_minutes',
                   'provider_progress_age_minutes','branch_head','passed',
                   'expected_sha','by_thread','by_account','by_backend','invalidated'
               )
           )
    )
"#;

// UNION ALL includes seeded group copies, trimmed messages, every receipt,
// resolved decisions and visual IDs (locate falls back to chat-images).
// Return SQL NULL for malformed lists/elements so the typed read below fails
// the entire scan. json_each alone would silently lose an empty object.
const IMAGE_IDS: &str = r#"
    WITH fields AS (
        -- Also retain signoff requests inside tool input. Nested "visual"
        -- booleans are worker flags.
        SELECT j.key, j.type, j.value FROM main.thread_items i, json_tree(i.data) j
        WHERE j.key='images' OR (j.key='visual'
              AND NOT (j.path!='$' AND j.type IN ('true','false')))
    ), lists(ids) AS (
        SELECT images FROM main.messages
        UNION ALL SELECT CASE WHEN signoff_for IS NULL OR json_array_length(images)>0
                              THEN images END FROM main.decisions
        UNION ALL SELECT CASE WHEN type='array' THEN value END FROM fields WHERE key='images'
    )
    SELECT NULL FROM lists
        WHERE typeof(ids)!='text' OR instr(ids,char(0))>0
           OR NOT json_valid(ids) OR json_type(ids)!='array'
    UNION ALL SELECT CASE WHEN j.type='text' THEN j.value END FROM lists, json_each(ids) j
    UNION ALL SELECT CASE WHEN type='text' THEN value END FROM fields WHERE key='visual'
    UNION ALL SELECT CASE WHEN substr(file,1,length(id)+1)=id||'.' AND instr(file,'/')=0
                          THEN id END FROM main.visuals
"#;

fn image_id(value: &str) -> Result<Uuid> {
    let id = Uuid::parse_str(value)?;
    ensure!(id.to_string() == value, "Unrecognized image ID");
    Ok(id)
}

fn stored_ids(conn: &Connection) -> Result<HashSet<Uuid>> {
    let tx = conn.unchecked_transaction()?;
    for (query, reason) in [
        (UNKNOWN_SCHEMA, "Unrecognized image schema"),
        (UNRESOLVED_RECEIPT, "Unresolved delivery receipt"),
        (UNKNOWN_ITEM, "Unrecognized timeline data"),
    ] {
        ensure!(!tx.query_row(query, [], |row| row.get::<_, bool>(0))?, reason);
    }
    let mut ids = HashSet::new();
    {
        let mut statement = tx.prepare(IMAGE_IDS)?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            ids.insert(image_id(&row.get::<_, String>(0)?)?);
        }
    }
    tx.commit()?;
    Ok(ids)
}

fn file_id(name: &str) -> Option<Uuid> {
    let (stem, extension) = name.rsplit_once('.')?;
    let id = image_id(stem).ok()?;
    (matches!(extension, "png" | "jpg" | "webp" | "gif")
        && id.get_version_num() == 4
        && id.get_variant() == uuid::Variant::RFC4122)
        .then_some(id)
}

// Linux: pin each directory while opening the next component. Checking
// is_symlink() before read_dir(path) alone leaves a directory-swap race.
fn pinned(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

#[derive(PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    changed: (i64, i64),
    bytes: u64,
}

fn inventory(folder: &Path) -> Result<BTreeMap<Uuid, Stamp>> {
    ensure!(folder.is_absolute(), "Expected absolute image directory");
    let mut dir = File::open("/")?;
    for component in folder.components() {
        let name = match component {
            Component::RootDir => continue,
            Component::Normal(name) => name,
            _ => anyhow::bail!("Invalid image directory component"),
        };
        dir = match File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(pinned(&dir).join(name))
        {
            Ok(next) => next,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(e.into()),
        };
    }

    let mut files = BTreeMap::new();
    let mut seen = HashSet::new();
    for entry in fs::read_dir(pinned(&dir))? {
        let entry = entry?;
        let Some(id) = entry.file_name().to_str().and_then(file_id) else {
            continue;
        };
        // More than one extension (including a link) makes this ID ambiguous.
        if !seen.insert(id) {
            files.remove(&id);
            continue;
        }
        let meta = entry.metadata()?; // DirEntry::metadata never follows symlinks.
        if meta.is_file() && meta.nlink() == 1 && (1..=20 * 1_048_576).contains(&meta.len()) {
            files.insert(
                id,
                Stamp {
                    device: meta.dev(),
                    inode: meta.ino(),
                    changed: (meta.ctime(), meta.ctime_nsec()),
                    bytes: meta.len(),
                },
            );
        }
    }
    Ok(files)
}

fn version(conn: &Connection) -> Result<(u64, i64)> {
    // total_changes covers this connection, data_version covers other writers.
    ensure!(conn.is_autocommit(), "Cannot scan an existing transaction");
    let external = conn.query_row("PRAGMA main.data_version", [], |r| r.get(0))?;
    Ok((conn.total_changes(), external))
}

/// Return only possible orphan IDs, never paths or a deletion plan. The live
/// callback must return a complete snapshot, or None. Discard the whole report
/// if any source is unreadable, ambiguous or changes during the scan.
pub(crate) fn dry_run(
    conn: &Connection,
    data: &Path,
    mut live: impl FnMut() -> Option<LiveReferences>,
) -> Result<Vec<Uuid>> {
    let before = version(conn)?;
    let snapshot = live().context("Unknown draft, send or transfer references")?;
    let folder = super::chat_dir(data);
    let files = inventory(&folder)?;
    let mut keep = stored_ids(conn)?;
    for value in snapshot.drafts.iter().chain(&snapshot.sends) {
        keep.insert(image_id(value)?);
    }
    for path in &snapshot.transfers {
        // Prompt paths are evidence only. Never open or canonicalize them.
        let name = path.file_name().context("Missing transfer file name")?;
        ensure!(
            path.as_os_str() == folder.join(name).as_os_str(),
            "Unknown transfer path"
        );
        let id = name.to_str().and_then(file_id).context("Unknown transfer image")?;
        keep.insert(id);
    }

    ensure!(files == inventory(&folder)?, "Image inventory changed");
    ensure!(live().as_ref() == Some(&snapshot), "Live image references changed");
    ensure!(before == version(conn)?, "Delivery history changed");
    Ok(files.into_keys().filter(|id| !keep.contains(id)).collect())
}

#[cfg(test)]
mod tests {
    use super::super::chat_dir;
    use super::*;
    use crate::store::Store;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    const SEED: &str = "
        INSERT INTO projects(id,name,created_at) VALUES('p','Project',1);
        INSERT INTO chats(id,kind,created_at) VALUES('ask','ask',1),('group','group',1);
        INSERT INTO threads(id,project_id,kind,title,task,backend,profile,status,created_by)
        VALUES('lead','p','coordinator','','','claude','read_only','idle','user'),
              ('second','p','reviewer','','','codex','read_only','idle','user'),
              ('worker','p','worker','','','claude','read_only','idle','user');
    ";

    fn fixture() -> Result<(TempDir, Store)> {
        let root = tempfile::Builder::new()
            .prefix("council-test-")
            .tempdir_in("/dev/shm")?;
        fs::create_dir(chat_dir(root.path()))?;
        let store = Store::open(&root.path().join("fixture.db"))?;
        store.conn().execute_batch(SEED)?;
        Ok((root, store))
    }

    fn image(data: &Path) -> Result<Uuid> {
        let id = Uuid::new_v4();
        fs::write(chat_dir(data).join(format!("{id}.png")), b"\x89PNG\r\n\x1a\n")?;
        Ok(id)
    }

    fn complete() -> LiveReferences {
        LiveReferences {
            revision: 1,
            drafts: vec![],
            sends: vec![],
            transfers: vec![],
        }
    }

    fn scan(conn: &Connection, data: &Path) -> Result<Vec<Uuid>> {
        dry_run(conn, data, || Some(complete()))
    }

    #[test]
    fn shared_history_and_receipts_survive_one_owner_detaching() -> Result<()> {
        let (root, store) = fixture()?;
        let data = root.path();
        let conn = store.conn();
        let shared = image(data)?.to_string();
        let worker = image(data)?.to_string();
        let project = image(data)?.to_string();
        let orphan = image(data)?;
        conn.execute_batch("
            INSERT INTO send_routes VALUES('send-ask',zeroblob(32)),('send-project',zeroblob(32)),
                                          ('send-worker',zeroblob(32));
        ")?;
        conn.execute(
            "INSERT INTO messages(id,chat_id,speaker,text,created_at,images,prompt_id,trimmed_from_context)
             VALUES('send-ask','ask','user','',1,json_array(?1),NULL,1),
                   ('reply','ask','seat','',2,'[]','send-ask',0),
                   ('copy','group','user','',3,json_array(?1),NULL,0)",
            [&shared],
        )?;
        conn.execute(
            "INSERT INTO thread_items(id,thread_id,kind,data,ref,status,created_at)
             VALUES('one','lead','user',json_object('images',json_array(?1),'chat','send-project',
                     'delivery',json_object('coordinator','sent','reviewer','failed')),'send-project','sent',1),
                   ('two','second','user',json_object('images',json_array(?1)),'send-project','failed',1),
                   ('three','worker','user',json_object('images',json_array(?2)),'send-worker','sending',1)",
            [&project, &worker],
        )?;
        assert_eq!(scan(&conn, data)?, [orphan]);
        conn.execute("UPDATE messages SET images='[]' WHERE id='copy'", [])?;
        assert_eq!(scan(&conn, data)?, [orphan]);
        conn.execute("UPDATE messages SET images=json_array(?1) WHERE id='copy'", [&shared])?;
        conn.execute("UPDATE messages SET images='[]' WHERE id='send-ask'", [])?;
        conn.execute_batch("PRAGMA query_only=ON")?;
        let before = conn.total_changes();
        assert_eq!(scan(&conn, data)?, [orphan]);
        assert_eq!(conn.total_changes(), before);
        assert_eq!(fs::read_dir(chat_dir(data))?.count(), 4);
        Ok(())
    }

    #[test]
    fn keeps_decisions_signoffs_drafts_sends_and_prompt_paths() -> Result<()> {
        let (root, store) = fixture()?;
        let data = root.path();
        let conn = store.conn();
        conn.execute(
            "INSERT INTO decisions(id,chat_id,question,options,ts,images,signoff_for,answer)
             VALUES('d','','?','[]',1,json_array(?1),'worker','Approve')",
            [image(data)?.to_string()],
        )?;
        conn.execute(
            "INSERT INTO thread_items(id,thread_id,kind,data,created_at)
             VALUES('s','worker','signoff',json_object('images',json_array(?1)),1),
                   ('v','worker','image',json_object('visual',?2),2),
                   ('t','worker','tool',json_object('input',json_object('images',json_array(?3))),3)",
            [image(data)?.to_string(), image(data)?.to_string(), image(data)?.to_string()],
        )?;
        let draft = image(data)?;
        let send = image(data)?;
        let transfer = image(data)?;
        let orphan = image(data)?;
        let path = chat_dir(data).join(format!("{transfer}.png"));
        assert!(dry_run(&conn, data, || None).is_err());
        let report = dry_run(&conn, data, || Some(LiveReferences {
            drafts: vec![draft.to_string()],
            sends: vec![send.to_string()],
            transfers: vec![path.clone()],
            ..complete()
        }))?;
        assert_eq!(report, [orphan]);
        Ok(())
    }

    #[test]
    fn unknown_references_veto_the_whole_report() -> Result<()> {
        let (root, store) = fixture()?;
        let conn = store.conn();
        let orphan = image(root.path())?;
        conn.execute("INSERT INTO thread_items(id,thread_id,kind,created_at)
                      VALUES('msg','worker','user',1)", [])?;
        assert_eq!(scan(&conn, root.path())?, [orphan]);
        for bad in [
            "{",
            "null",
            "{}",
            "{\"images\":[]}\0{}",
            r#"{"images":{}}"#,
            r#"{"images":[0]}"#,
            r#"{"images":["../x"]}"#,
            r#"{"images":[],"images":[]}"#,
            r#"{"attachments":[]}"#,
            r#"{"delivery":{"images":[]}}"#,
        ] {
            conn.execute("UPDATE thread_items SET data=?1", [bad])?;
            assert!(scan(&conn, root.path()).is_err(), "{bad}");
        }
        conn.execute("UPDATE thread_items SET data=NULL", [])?;
        conn.execute("INSERT INTO send_routes VALUES('send-pending',zeroblob(32))", [])?;
        assert!(scan(&conn, root.path()).is_err());
        conn.execute("UPDATE thread_items SET ref='send-pending',status='sent'", [])?;
        assert_eq!(scan(&conn, root.path())?, [orphan]);
        conn.execute_batch("ALTER TABLE messages ADD COLUMN future_attachments TEXT")?;
        assert!(scan(&conn, root.path()).is_err());
        Ok(())
    }

    #[test]
    fn concurrent_send_invalidates_a_previously_empty_snapshot() -> Result<()> {
        let (root, store) = fixture()?;
        let data = root.path();
        let path = data.join("fixture.db");
        let conn = store.conn();
        let id = image(data)?;
        assert_eq!(scan(&conn, data)?, [id]);

        let mut revision = 0;
        let changed = dry_run(&conn, data, || {
            revision += 1;
            Some(LiveReferences { revision, ..complete() })
        });
        assert!(changed.is_err());
        assert_eq!(revision, 2);

        // Interleave a commit from another connection after the history read,
        // before reporting. The provisional orphan is now a group attachment.
        let mut pass = 0;
        let stale = dry_run(&conn, data, || {
            pass += 1;
            if pass == 2 {
                let writer = Connection::open(&path).unwrap();
                writer.execute(
                    "INSERT INTO messages(id,chat_id,speaker,text,created_at,images)
                     VALUES('post','group','user','',1,json_array(?1))",
                    [id.to_string()],
                ).unwrap();
            }
            Some(complete())
        });
        assert_eq!(pass, 2);
        assert!(stale.is_err());
        assert!(scan(&conn, data)?.is_empty());
        Ok(())
    }

    #[test]
    fn rejects_traversal_links_and_ambiguous_names_without_touching_targets() -> Result<()> {
        let (root, store) = fixture()?;
        let data = root.path();
        let conn = store.conn();
        let dir = chat_dir(data);
        let outside = data.join("outside.png");
        fs::write(&outside, b"private")?;
        symlink(&outside, dir.join(format!("{}.png", Uuid::new_v4())))?;
        fs::hard_link(&outside, dir.join(format!("{}.jpg", Uuid::new_v4())))?;
        fs::create_dir(dir.join(format!("{}.png", Uuid::new_v4())))?;
        fs::write(dir.join("draft.png"), b"unknown")?;
        let duplicate = image(data)?;
        fs::write(dir.join(format!("{duplicate}.gif")), b"GIF89a")?;
        let orphan = image(data)?;
        assert_eq!(scan(&conn, data)?, [orphan]);

        let traversal = dir.join("../chat-images").join(format!("{orphan}.png"));
        assert!(dry_run(&conn, data, || Some(LiveReferences {
            transfers: vec![traversal.clone()],
            ..complete()
        })).is_err());
        assert!(scan(&conn, &dir.join("..")).is_err());
        let alias = data.join("alias");
        symlink(data, &alias)?;
        assert!(scan(&conn, &alias).is_err());
        let other = data.join("other");
        fs::create_dir(&other)?;
        symlink(&dir, chat_dir(&other))?;
        assert!(scan(&conn, &other).is_err());
        assert_eq!(fs::read(outside)?.as_slice(), b"private");
        Ok(())
    }
}
