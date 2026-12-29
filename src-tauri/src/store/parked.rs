//! The parking lot: side ideas, tangents and loose ends from conversations, on a small board
//! (parked → next → doing → done). Each card can point back at the message it came from.

use super::{now_ms, Store};
use anyhow::{bail, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

pub const PARK_STATUSES: &[&str] = &["parked", "next", "doing", "done", "dropped"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Parked {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub detail: String,
    pub status: String,
    /// "thread" (a worker or the coordinator) or "chat" (a group chat).
    pub source_kind: Option<String>,
    pub source_id: Option<String>,
    /// The item or message it came from, when known.
    pub source_item: Option<String>,
    pub by_label: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Default)]
pub struct NewParked<'a> {
    pub project_id: &'a str,
    pub title: &'a str,
    pub detail: &'a str,
    pub source_kind: Option<&'a str>,
    pub source_id: Option<&'a str>,
    pub source_item: Option<&'a str>,
    pub by_label: &'a str,
}

const COLS: &str = "id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, created_at, updated_at";

fn row(r: &Row) -> rusqlite::Result<Parked> {
    Ok(Parked { id: r.get(0)?, project_id: r.get(1)?, title: r.get(2)?, detail: r.get(3)?, status: r.get(4)?, source_kind: r.get(5)?, source_id: r.get(6)?, source_item: r.get(7)?, by_label: r.get(8)?, created_at: r.get(9)?, updated_at: r.get(10)? })
}

/// Same idea, different wording: lowercase letters and digits only.
pub fn dedupe_key(title: &str) -> String {
    title.to_lowercase().chars().filter(|c| c.is_alphanumeric()).take(80).collect()
}

impl Store {
    /// Add a card. Returns None when the same title is already on the board.
    pub fn add_parked(&self, p: NewParked) -> Result<Option<Parked>> {
        let title: String = p.title.trim().chars().take(200).collect();
        if title.is_empty() {
            bail!("Give the idea a title");
        }
        let detail: String = p.detail.trim().chars().take(4000).collect();
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let n = self.conn().execute(
            "INSERT OR IGNORE INTO parked(id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, dedupe, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'parked', ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![id, p.project_id, title, detail, p.source_kind, p.source_id, p.source_item, p.by_label, dedupe_key(&title), now],
        )?;
        if n == 0 {
            return Ok(None);
        }
        Ok(Some(self.parked_one(&id)?))
    }

    pub fn parked_one(&self, id: &str) -> Result<Parked> {
        Ok(self.conn().query_row(&format!("SELECT {COLS} FROM parked WHERE id = ?1"), [id], row)?)
    }

    /// The board, newest first within each column.
    pub fn parked(&self, project_id: &str) -> Result<Vec<Parked>> {
        let c = self.conn();
        let mut q = c.prepare(&format!("SELECT {COLS} FROM parked WHERE project_id = ?1 ORDER BY updated_at DESC"))?;
        let v = q.query_map([project_id], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn update_parked(&self, id: &str, title: &str, detail: &str, status: &str) -> Result<Parked> {
        if !PARK_STATUSES.contains(&status) {
            bail!("status must be one of {}", PARK_STATUSES.join(", "));
        }
        let title: String = title.trim().chars().take(200).collect();
        if title.is_empty() {
            bail!("Give the idea a title");
        }
        self.conn().execute("UPDATE parked SET title = ?2, detail = ?3, status = ?4, dedupe = ?5, updated_at = ?6 WHERE id = ?1", params![id, title, detail.trim(), status, dedupe_key(&title), now_ms()])?;
        self.parked_one(id)
    }

    /// Move many cards at once, all or none. Returns how many changed: cards that are gone, in another
    /// project or already there don't count, and keep their place on the board.
    pub fn move_parked(&self, project_id: &str, ids: &[String], status: &str) -> Result<usize> {
        if !PARK_STATUSES.contains(&status) {
            bail!("status must be one of {}", PARK_STATUSES.join(", "));
        }
        let mut c = self.conn();
        let tx = c.transaction()?;
        let now = now_ms();
        let mut n = 0;
        {
            let mut q = tx.prepare("UPDATE parked SET status = ?3, updated_at = ?4 WHERE id = ?1 AND project_id = ?2 AND status <> ?3")?;
            for id in ids {
                n += q.execute(params![id, project_id, status, now])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// Delete many cards for good, all or none. Returns how many were deleted.
    pub fn delete_parked_many(&self, project_id: &str, ids: &[String]) -> Result<usize> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        let mut n = 0;
        {
            let mut q = tx.prepare("DELETE FROM parked WHERE id = ?1 AND project_id = ?2")?;
            for id in ids {
                n += q.execute(params![id, project_id])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    pub fn delete_parked(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM parked WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Where the last automatic scan of a conversation stopped (ms), and when it ran.
    pub fn park_scan(&self, source_id: &str) -> Result<Option<(i64, i64)>> {
        Ok(self.conn().query_row("SELECT scanned_to, scanned_at FROM park_scans WHERE source_id = ?1", [source_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    pub fn set_park_scan(&self, source_id: &str, scanned_to: i64) -> Result<()> {
        self.conn().execute("INSERT INTO park_scans(source_id, scanned_to, scanned_at) VALUES (?1, ?2, ?3) ON CONFLICT(source_id) DO UPDATE SET scanned_to = ?2, scanned_at = ?3", params![source_id, scanned_to, now_ms()])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_basics() {
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let a = s.add_parked(NewParked { project_id: &p.id, title: "Try a day/night cycle", detail: "came up while fixing lights", ..Default::default() }).unwrap().unwrap();
        assert!(s.add_parked(NewParked { project_id: &p.id, title: "try a Day-Night cycle!", ..Default::default() }).unwrap().is_none(), "same idea twice");
        let b = s.update_parked(&a.id, &a.title, "", "next").unwrap();
        assert_eq!(b.status, "next");
        assert!(s.update_parked(&a.id, &a.title, "", "nope").is_err());
        assert_eq!(s.parked(&p.id).unwrap().len(), 1);
        s.set_park_scan("t1", 5).unwrap();
        assert_eq!(s.park_scan("t1").unwrap().unwrap().0, 5);
        s.delete_parked(&a.id).unwrap();
        assert!(s.parked(&p.id).unwrap().is_empty());
    }

    #[test]
    fn many_at_once_stay_in_their_project() {
        let s = Store::in_memory().unwrap();
        let project = |name: &str| s.create_project(&crate::store::ProjectInput { name: name.into(), short: name.to_lowercase(), ..Default::default() }).unwrap().id;
        let (p, other) = (project("P"), project("Q"));
        let add = |project_id: &str, title: &str| s.add_parked(NewParked { project_id, title, ..Default::default() }).unwrap().unwrap().id;
        let ids = vec![add(&p, "one"), add(&p, "two"), add(&other, "three"), "gone".to_string()];
        add(&p, "four");

        assert!(s.move_parked(&p, &ids, "nope").is_err());
        assert_eq!(s.move_parked(&p, &ids, "dropped").unwrap(), 2);
        assert_eq!(s.move_parked(&p, &ids, "dropped").unwrap(), 0, "already there");
        assert_eq!(s.parked(&p).unwrap().iter().filter(|c| c.status == "dropped").count(), 2);
        assert_eq!(s.parked(&other).unwrap()[0].status, "parked");

        assert_eq!(s.delete_parked_many(&p, &ids).unwrap(), 2);
        assert_eq!(s.parked(&p).unwrap().iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["four"]);
        assert_eq!(s.parked(&other).unwrap().len(), 1);
    }
}
