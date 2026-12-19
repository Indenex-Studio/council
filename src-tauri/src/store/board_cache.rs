//! One cache slot per project. A late fetch must neither return data nor replace
//! another configuration's slot, including after switching away and back.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};

#[derive(Debug)]
pub struct BoardKey {
    pub project: String,
    pub board: String,
    pub revision: i64,
}

impl BoardKey {
    pub fn current(&self, db: &Connection) -> Result<()> {
        let current: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id=?1 AND board=?2 AND updated_at=?3)",
            params![self.project, self.board, self.revision],
            |row| row.get(0),
        )?;
        ensure!(current, "Board configuration changed. Reload the board.");
        Ok(())
    }

    pub fn read(&self, db: &Connection) -> Result<Option<String>> {
        // Caller holds the store lock across both statements. Old unscoped rows miss.
        self.current(db)?;
        use rusqlite::OptionalExtension;
        let entry: Option<String> = db
            .query_row(
                "SELECT data FROM board_cache WHERE project_id=?1",
                [&self.project],
                |row| row.get(0),
            )
            .optional()?;
        Ok(entry
            .and_then(|s| serde_json::from_str::<(String, i64, String)>(&s).ok())
            .filter(|(board, revision, _)| board == &self.board && *revision == self.revision)
            .map(|(_, _, data)| data))
    }

    pub fn finish(&self, db: &Connection, data: &str, at: i64) -> Result<()> {
        let entry = serde_json::to_string(&(&self.board, self.revision, data))?;
        let changed = db.execute(
            "INSERT INTO board_cache(project_id,data,fetched_at)
             SELECT id,?4,?5 FROM projects WHERE id=?1 AND board=?2 AND updated_at=?3
             ON CONFLICT(project_id) DO UPDATE SET data=excluded.data, fetched_at=excluded.fetched_at",
            params![self.project, self.board, self.revision, entry, at],
        )?;
        ensure!(
            changed == 1,
            "Board changed during fetch. Reload the board."
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_switch_rejects_cached_and_outstanding_reads() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE projects(id TEXT PRIMARY KEY,board TEXT,updated_at INTEGER);
            CREATE TABLE board_cache(project_id TEXT PRIMARY KEY,data TEXT,fetched_at INTEGER);
            INSERT INTO projects VALUES('p','X/1',1);
            INSERT INTO board_cache VALUES('p','{}',0);",
        )?;
        let key = |board: &str, revision| BoardKey {
            project: "p".into(),
            board: board.into(),
            revision,
        };
        let first = key("X/1", 1);
        assert!(first.read(&db)?.is_none());
        first.finish(&db, "private", 1)?;
        assert_eq!(first.read(&db)?.as_deref(), Some("private"));
        db.execute("UPDATE projects SET board='X/2',updated_at=2", [])?;
        let second = key("X/2", 2);
        assert!(first.read(&db).is_err());
        assert!(second.read(&db)?.is_none());
        second.finish(&db, "new", 2)?;
        assert!(first.finish(&db, "late", 3).is_err());
        assert_eq!(second.read(&db)?.as_deref(), Some("new"));
        db.execute("UPDATE projects SET board='X/1',updated_at=3", [])?;
        assert!(first.finish(&db, "late", 4).is_err());
        assert!(key("X/1", 3).read(&db)?.is_none());
        Ok(())
    }
}
