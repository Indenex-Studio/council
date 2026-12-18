//! Visuals: concept art, progress shots and finals that workers and the coordinator share.

use super::{now_ms, Store};
use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Visual {
    pub id: String,
    pub project_id: String,
    pub thread_id: Option<String>,
    /// concept | progress | final
    pub kind: String,
    pub caption: String,
    /// File name inside the project's visuals folder.
    pub file: String,
    pub mime: String,
    pub by_label: String,
    pub by_backend: String,
    /// new | approved | changes
    pub status: String,
    pub feedback: Option<String>,
    pub created_at: i64,
}

const COLS: &str = "id, project_id, thread_id, kind, caption, file, mime, by_label, by_backend, status, feedback, created_at";

fn row(r: &Row) -> rusqlite::Result<Visual> {
    Ok(Visual {
        id: r.get(0)?,
        project_id: r.get(1)?,
        thread_id: r.get(2)?,
        kind: r.get(3)?,
        caption: r.get(4)?,
        file: r.get(5)?,
        mime: r.get(6)?,
        by_label: r.get(7)?,
        by_backend: r.get(8)?,
        status: r.get(9)?,
        feedback: r.get(10)?,
        created_at: r.get(11)?,
    })
}

pub struct NewVisual<'a> {
    pub id: &'a str,
    pub project_id: &'a str,
    pub thread_id: Option<&'a str>,
    pub kind: &'a str,
    pub caption: &'a str,
    pub file: &'a str,
    pub mime: &'a str,
    pub by_label: &'a str,
    pub by_backend: &'a str,
}

impl Store {
    pub fn add_visual(&self, v: NewVisual) -> Result<Visual> {
        anyhow::ensure!(["concept", "progress", "final"].contains(&v.kind), "kind must be concept, progress or final");
        self.conn().execute(
            &format!("INSERT INTO visuals({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'new', NULL, ?10)"),
            params![v.id, v.project_id, v.thread_id, v.kind, v.caption, v.file, v.mime, v.by_label, v.by_backend, now_ms()],
        )?;
        self.visual(v.id)
    }

    pub fn visual(&self, id: &str) -> Result<Visual> {
        self.conn().query_row(&format!("SELECT {COLS} FROM visuals WHERE id = ?1"), params![id], row).optional()?.with_context(|| format!("no visual {id}"))
    }

    /// A project's visuals, newest first; optionally one thread's.
    pub fn visuals(&self, project_id: &str, thread_id: Option<&str>) -> Result<Vec<Visual>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {COLS} FROM visuals WHERE project_id = ?1 AND (?2 IS NULL OR thread_id = ?2) ORDER BY created_at DESC, rowid DESC"))?;
        let rows = st.query_map(params![project_id, thread_id], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_visuals_status(&self, ids: &[String], status: &str, feedback: Option<&str>) -> Result<()> {
        anyhow::ensure!(["new", "approved", "changes"].contains(&status), "bad status");
        let c = self.conn();
        for id in ids {
            c.execute("UPDATE visuals SET status = ?1, feedback = ?2 WHERE id = ?3", params![status, feedback, id])?;
        }
        Ok(())
    }

    pub fn delete_visual(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM visuals WHERE id = ?1", params![id])?;
        Ok(())
    }
}
