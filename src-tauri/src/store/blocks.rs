//! What lets Council read a little of `thread_items` instead of all of it.
//!
//! * `item_blocks`: a stamp for every `BLOCK` row numbers, a new random one with each change to a row in them.
//!   Same stamp, same rows, so a backup leaves out the blocks it already has (`backup::archive`). Triggers
//!   set them, so no writer can forget to, also not an older Council on the same database. Random, because
//!   two computers that go on from the same backup must not count to the same number.
//! * Indexes for the kinds of entry that are asked about for every worker.

use super::projects::CLOUD_OPEN;
use anyhow::Result;
use rusqlite::Connection;

/// Row numbers in one block.
pub(crate) const BLOCK: i64 = 2000;

pub(super) fn init(c: &Connection) -> Result<()> {
    // Building an index goes through the whole table, once.
    c.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS timeline_signoff ON thread_items(thread_id) WHERE kind='signoff';
         CREATE INDEX IF NOT EXISTS timeline_cloud_open ON thread_items(thread_id) WHERE {CLOUD_OPEN};"
    ))?;
    if c.table_exists(None, "item_blocks")? {
        return Ok(());
    }
    // An update and an insert that can't conflict: the conflict clause of whoever writes the row would
    // replace one in a trigger.
    let stamp = |row: &str| format!(
        "UPDATE item_blocks SET stamp=random() WHERE block={row}.rowid/{BLOCK};
         INSERT INTO item_blocks(block,stamp) SELECT {row}.rowid/{BLOCK},random() WHERE NOT EXISTS(SELECT 1 FROM item_blocks WHERE block={row}.rowid/{BLOCK});"
    );
    let (new, old) = (stamp("new"), stamp("old"));
    let tx = c.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "CREATE TABLE item_blocks(block INTEGER PRIMARY KEY, stamp INTEGER NOT NULL);
         CREATE TRIGGER item_blocks_insert AFTER INSERT ON thread_items BEGIN {new} END;
         CREATE TRIGGER item_blocks_update AFTER UPDATE ON thread_items BEGIN {new} {old} END;
         CREATE TRIGGER item_blocks_delete AFTER DELETE ON thread_items BEGIN {old} END;
         WITH RECURSIVE n(i,last) AS (SELECT 0, max(rowid)/{BLOCK} FROM thread_items UNION ALL SELECT i+1,last FROM n WHERE i<last)
           INSERT INTO item_blocks(block,stamp) SELECT i,random() FROM n WHERE last IS NOT NULL;"
    ))?;
    Ok(tx.commit()?)
}

#[cfg(test)]
mod tests {
    use super::super::Store;
    use super::*;
    use std::collections::BTreeMap;

    fn stamps(s: &Store) -> BTreeMap<i64, i64> {
        let c = s.conn();
        let mut q = c.prepare("SELECT block,stamp FROM item_blocks").unwrap();
        let v = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
        v
    }

    #[test]
    fn every_way_to_change_a_row_gives_its_block_a_new_stamp() {
        let s = Store::in_memory().unwrap();
        s.conn().execute_batch(
            "INSERT INTO projects(id,name,created_at) VALUES('p','P',1);
             INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by) VALUES('a','p','A','-','codex','x','done','user'),('b','p','B','-','codex','x','done','user');
             INSERT INTO thread_items(rowid,id,thread_id,kind,created_at) VALUES(1,'1','a','user',1),(2000,'2','a','user',1),(4000,'3','b','user',1),(6000,'4','a','user',1);").unwrap();
        let mut before = stamps(&s);
        assert_eq!(before.keys().copied().collect::<Vec<_>>(), [0, 1, 2, 3]);
        for (sql, changed) in [
            ("UPDATE thread_items SET text='x' WHERE id='1'", vec![0]),
            ("INSERT INTO thread_items(rowid,id,thread_id,kind,created_at) VALUES(3999,'5','a','user',1)", vec![1]),
            ("INSERT OR IGNORE INTO thread_items(rowid,id,thread_id,kind,created_at) VALUES(4001,'6','a','user',1)", vec![2]),
            ("INSERT OR REPLACE INTO thread_items(rowid,id,thread_id,kind,created_at) VALUES(4001,'6','a','note',1)", vec![2]),
            ("UPDATE OR REPLACE thread_items SET status='y' WHERE id='4'", vec![3]),
            ("UPDATE thread_items SET rowid=8000 WHERE id='4'", vec![3, 4]),
            ("DELETE FROM thread_items WHERE id='2'", vec![1]),
            ("UPDATE threads SET title='other' WHERE id='a'", vec![]),
            // Its entries go with it.
            ("DELETE FROM threads WHERE id='b'", vec![2]),
            ("DELETE FROM thread_items", vec![0, 1, 2, 4]),
        ] {
            s.conn().execute(sql, []).unwrap();
            let after = stamps(&s);
            assert_eq!(after.iter().filter(|(b, v)| before.get(b) != Some(v)).map(|(b, _)| *b).collect::<Vec<_>>(), changed, "{sql}");
            before = after;
        }
    }

    #[test]
    fn a_database_from_before_gets_stamps_once() {
        let s = Store::in_memory().unwrap();
        let c = s.conn();
        c.execute_batch(
            "DROP TABLE item_blocks; DROP TRIGGER item_blocks_insert; DROP TRIGGER item_blocks_update; DROP TRIGGER item_blocks_delete;
             PRAGMA foreign_keys=OFF; INSERT INTO thread_items(rowid,id,thread_id,kind,created_at) VALUES(5000,'1','a','user',1);").unwrap();
        init(&c).unwrap();
        drop(c);
        let first = stamps(&s);
        assert_eq!(first.len(), 3);
        init(&s.conn()).unwrap();
        assert_eq!(stamps(&s), first);
    }

    #[test]
    fn what_is_asked_about_every_worker_has_an_index() {
        let s = Store::in_memory().unwrap();
        let c = s.conn();
        let plan = |sql: &str| -> String {
            let mut q = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let v: Vec<String> = q.query_map([], |r| r.get(3)).unwrap().map(|r| r.unwrap()).collect();
            v.join("; ")
        };
        for (what, index) in [("kind='review' ORDER BY rowid DESC LIMIT 1", "timeline_review"), ("kind='signoff' ORDER BY rowid DESC LIMIT 1", "timeline_signoff"),
            ("kind = 'approval' AND status = 'open'", "timeline_open"), (CLOUD_OPEN, "timeline_cloud_open")] {
            let p = plan(&format!("SELECT * FROM thread_items WHERE thread_id='a' AND {what}"));
            assert!(p.contains(&format!("INDEX {index} ")), "{what}: {p}");
        }
    }
}
