//! Worker files live outside council.db, shared project folders and the backup mirror.
//! Only committed objects are addressable. One transaction per frame permits restart/replay.
use super::{Grant, Owner};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

pub(super) const BLOCK: usize = 192 * 1024;
pub(super) const LIMIT: u64 = 512 * 1024 * 1024;

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct FileInfo {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

pub(super) fn valid_name(name: &str) -> bool {
    (1..=128).contains(&name.len()) && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(super) fn directory(data: &Path, dir: &str) -> Result<std::path::PathBuf> {
    let path = data.join(dir);
    match std::fs::DirBuilder::new().mode(0o700).create(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    let m = path.symlink_metadata()?;
    ensure!(m.is_dir() && m.mode() & 0o077 == 0 && m.uid() == unsafe { libc::geteuid() }, "unsafe artifact directory");
    Ok(path)
}

pub(super) fn database(data: &Path, folder: &str) -> Result<Connection> {
    let path = directory(data, folder)?.join("private.sqlite");
    use std::os::unix::fs::OpenOptionsExt;
    match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    let m = path.symlink_metadata()?;
    ensure!(m.is_file() && m.nlink() == 1 && m.mode() & 0o077 == 0, "unsafe artifact database");
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(15))?;
    db.execute_batch("PRAGMA synchronous=FULL;")?;
    Ok(db)
}

pub(super) fn open(data: &Path) -> Result<Connection> {
    let db = database(data,"worker-artifacts")?;
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS captures(
          project TEXT NOT NULL, author TEXT NOT NULL, ticket TEXT PRIMARY KEY,
          manifest BLOB, acknowledged INTEGER NOT NULL DEFAULT 0);
        CREATE UNIQUE INDEX IF NOT EXISTS pending_capture ON captures(project,author) WHERE acknowledged=0;
        CREATE TABLE IF NOT EXISTS cloud_bases(
          project TEXT, author TEXT, oid TEXT NOT NULL, PRIMARY KEY(project,author));
        -- Old cloud_bases mixed launch pins with guesses from event timing.
        -- Never migrate those guesses or promote an old receipt automatically.
        CREATE TABLE IF NOT EXISTS launch_pins(
          project TEXT NOT NULL, author TEXT NOT NULL, repo TEXT NOT NULL,
          branch TEXT NOT NULL, oid TEXT NOT NULL, provenance TEXT NOT NULL,
          session TEXT, recorded_at INTEGER NOT NULL, PRIMARY KEY(project,author));
        CREATE TABLE IF NOT EXISTS launch_reviews(
          ticket TEXT PRIMARY KEY, base TEXT NOT NULL, head TEXT NOT NULL,
          patch TEXT NOT NULL, bundle TEXT NOT NULL, verified_at INTEGER NOT NULL);
        -- Pre-upgrade launch_pins lacked the worker branch and could lack a session.
        CREATE TABLE IF NOT EXISTS worker_launches(
          project TEXT NOT NULL, author TEXT NOT NULL, repo TEXT NOT NULL,
          branch TEXT NOT NULL, oid TEXT NOT NULL, provenance TEXT NOT NULL,
          session TEXT, recorded_at INTEGER NOT NULL, worker_branch TEXT NOT NULL,
          PRIMARY KEY(project,author));
        CREATE TABLE IF NOT EXISTS sealed_launches(
          ticket TEXT PRIMARY KEY, identity TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS recovered_sessions(
          ticket TEXT PRIMARY KEY, confirmed_at INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS seal_attempts(
          ticket TEXT PRIMARY KEY, attempts INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS cloud_dispatch(
          ticket TEXT PRIMARY KEY, item TEXT, unsent TEXT);
        CREATE TABLE IF NOT EXISTS cloud_initial(
          ticket TEXT PRIMARY KEY, repo TEXT NOT NULL, base TEXT NOT NULL,
          branch TEXT NOT NULL, label TEXT NOT NULL);
        CREATE VIEW IF NOT EXISTS awaiting_launch_pin AS
          SELECT c.ticket,i.repo,i.base,i.branch FROM captures c
          JOIN cloud_initial i USING(ticket) JOIN cloud_dispatch d USING(ticket)
          WHERE c.acknowledged=0 AND c.manifest IS NULL AND d.unsent IS NOT NULL AND d.item IS NOT NULL;
        CREATE TABLE IF NOT EXISTS cloud_outcomes(
          ticket TEXT PRIMARY KEY, error TEXT, recorded_at INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS launcher_keys(
          project TEXT, author TEXT, nonce TEXT NOT NULL, PRIMARY KEY(project,author));
        -- Older verified_reviews may have relied on unrelated launcher objects.
        -- Keep the old evidence intact, but only isolated checks authorize review.
        CREATE TABLE IF NOT EXISTS isolated_reviews(
          ticket TEXT PRIMARY KEY, base TEXT NOT NULL, head TEXT NOT NULL,
          patch TEXT NOT NULL, bundle TEXT NOT NULL, verified_at INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS abandoned_captures(
          ticket TEXT PRIMARY KEY, project TEXT NOT NULL, author TEXT NOT NULL,
          at INTEGER NOT NULL, reason TEXT NOT NULL, discarded INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS files(
          id TEXT PRIMARY KEY, project TEXT NOT NULL, author TEXT NOT NULL,
          name TEXT NOT NULL, size INTEGER NOT NULL, sha TEXT NOT NULL,
          received INTEGER DEFAULT 0, complete INTEGER DEFAULT 0, updated INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS blocks(
          file TEXT, pos INTEGER, bytes BLOB NOT NULL, digest TEXT NOT NULL, PRIMARY KEY(file,pos)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS readers(
          file TEXT, reader TEXT, PRIMARY KEY(file,reader)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS by_project ON files(project,complete,updated);
        CREATE TABLE IF NOT EXISTS recovery_revisions(
          project TEXT NOT NULL, author TEXT NOT NULL, revision INTEGER NOT NULL,
          PRIMARY KEY(project,author));
        CREATE TRIGGER IF NOT EXISTS recovery_manifest AFTER UPDATE OF manifest ON captures
        WHEN NEW.acknowledged=0 BEGIN
          INSERT INTO recovery_revisions VALUES(NEW.project,NEW.author,1)
          ON CONFLICT(project,author) DO UPDATE SET revision=revision+1;
        END;
        CREATE TRIGGER IF NOT EXISTS recovery_block AFTER UPDATE OF received ON files
        WHEN EXISTS(SELECT 1 FROM captures WHERE project=NEW.project AND author=NEW.author AND acknowledged=0)
        BEGIN
          INSERT INTO recovery_revisions VALUES(NEW.project,NEW.author,1)
          ON CONFLICT(project,author) DO UPDATE SET revision=revision+1;
        END;
        CREATE TRIGGER IF NOT EXISTS recovery_pin AFTER INSERT ON worker_launches BEGIN
          INSERT INTO recovery_revisions VALUES(NEW.project,NEW.author,1)
          ON CONFLICT(project,author) DO UPDATE SET revision=revision+1;
        END;")?;
    Ok(db)
}

pub(super) fn identity(project: &str, author: &str, info: &FileInfo) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&(project, author, info))?)))
}

#[cfg(test)]
thread_local! {
    pub(super) static VERIFIED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn verify_block(bytes: &[u8], digest: &str, pos: u64, size: u64) -> Result<()> {
    #[cfg(test)]
    VERIFIED_BYTES.with(|count|count.set(count.get()+bytes.len()));
    ensure!(bytes.len() <= BLOCK && pos <= size && bytes.len() as u64 <= size-pos
        && (!bytes.is_empty() || (pos == 0 && size == 0))
        && digest == format!("{:x}",Sha256::digest(bytes)), "damaged artifact block");
    Ok(())
}

/// Verify the entire ordered representation, including its block boundaries.
/// Callers that need the bytes for Git can retain them during this same pass.
pub(super) fn verify_blocks(db: &Connection, id: &str, info: &FileInfo, mut copy: Option<&mut Vec<u8>>) -> Result<()> {
    let mut stmt = db.prepare("SELECT pos,bytes,digest FROM blocks WHERE file=? ORDER BY pos")?;
    let mut rows = stmt.query([id])?;
    let mut pos = 0u64;
    let mut hash = Sha256::new();
    let mut seen = false;
    while let Some(row) = rows.next()? {
        let bytes = row.get_ref(1)?.as_blob()?;
        ensure!(row.get::<_,u64>(0)? == pos, "missing artifact block");
        verify_block(bytes,row.get_ref(2)?.as_str()?,pos,info.size)?;
        seen = true;
        pos += bytes.len() as u64;
        ensure!(pos <= info.size, "oversized artifact");
        hash.update(bytes);
        if let Some(dest) = copy.as_mut() { dest.extend_from_slice(bytes); }
    }
    ensure!(seen && pos == info.size && format!("{:x}",hash.finalize()) == info.sha256,
        "stored artifact does not match its SHA-256 or size");
    Ok(())
}

/// A cloud chunk has no receipt of its own. Check exactly one indexed block
/// for a replay. Only Capture::acknowledge may seal the whole manifest.
pub(super) fn stage_cloud(db: &mut Connection, g: &Grant, info: &FileInfo, offset: u64, encoded: &str) -> Result<()> {
    ensure!(g.owner == Owner::Worker && info.size <= 4*1024*1024, "invalid cloud source");
    let id = identity(&g.project_id,&g.thread_id,info)?;
    let stored = db.query_row("SELECT b.bytes,b.digest FROM files f
        LEFT JOIN blocks b ON b.file=f.id AND b.pos=?2
        WHERE f.id=?1 AND f.complete=1",params![id,offset],
        |r| Ok((r.get::<_,Vec<u8>>(0)?,r.get::<_,String>(1)?)));
    match stored {
        Ok((bytes,digest)) => {
            verify_block(&bytes,&digest,offset,info.size)?;
            ensure!(bytes == STANDARD.decode(encoded)?, "replayed cloud block differs");
        }
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            put(db,g,info,offset,encoded)?;
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub(super) fn put(db: &mut Connection, g: &Grant, info: &FileInfo, offset: u64, encoded: &str) -> Result<Value> {
    ensure!(g.owner == Owner::Worker && valid_name(&info.name), "invalid publisher or name");
    ensure!(info.size <= LIMIT && info.sha256.len() == 64 && info.sha256.bytes().all(|b| b.is_ascii_hexdigit()), "invalid size or SHA-256");
    ensure!(encoded.len() <= BLOCK * 4 / 3, "frame too large");
    let bytes = STANDARD.decode(encoded)?;
    let end = offset.checked_add(bytes.len() as u64).context("offset overflow")?;
    ensure!(end <= info.size && (end == info.size || bytes.len() >= 1024), "invalid frame length");
    let id = identity(&g.project_id, &g.thread_id, info)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = crate::store::now_ms();
    if offset == 0 {
        let cutoff = now - 7 * 86_400_000;
        // Pending cloud snapshots must survive unrelated uploads and stale dialogs.
        let expired = "SELECT id FROM files f WHERE project=? AND NOT complete AND updated<?
            AND NOT EXISTS(SELECT 1 FROM captures c WHERE c.project=f.project AND c.author=f.author AND c.acknowledged=0)";
        tx.execute(&format!("DELETE FROM blocks WHERE file IN ({expired})"), params![g.project_id,cutoff])?;
        tx.execute(&format!("DELETE FROM files WHERE id IN ({expired})"), params![g.project_id,cutoff])?;
    }
    let inserted = tx.execute("INSERT OR IGNORE INTO files(id,project,author,name,size,sha,updated) VALUES(?,?,?,?,?,?,?)",
        params![id, g.project_id, g.thread_id, info.name, info.size, info.sha256, now])?;
    if inserted == 1 {
        let (count, reserved): (u64,u64) = tx.query_row("SELECT count(*),sum(size) FROM files WHERE project=?", [&g.project_id],
            |r| Ok((r.get(0)?,r.get(1)?)))?;
        ensure!(count <= 4096 && reserved <= 8 * 1024 * 1024 * 1024, "project artifact quota exceeded");
    }
    let (received, complete): (u64,bool) = tx.query_row("SELECT received,complete FROM files WHERE id=?", [&id], |r| Ok((r.get(0)?,r.get(1)?)))?;
    if complete {
        // Release the writer reservation before the potentially large replay scan.
        drop(tx);
        let read = db.transaction()?;
        let intact: bool = read.query_row("SELECT EXISTS(SELECT 1 FROM files
            WHERE id=? AND project=? AND author=? AND name=? AND size=? AND sha=? AND received=size AND complete=1)",
            params![id,g.project_id,g.thread_id,info.name,info.size,info.sha256], |r|r.get(0))?;
        ensure!(intact, "stored artifact identity changed");
        verify_blocks(&read,&id,info,None)?;
        return Ok(json!({"id":id,"offset":info.size,"complete":true,"verified_sha256":info.sha256}));
    }
    if offset < received {
        return Ok(json!({"id":id,"offset":received,"complete":complete}));
    }
    ensure!(received == offset, "resume from byte {received}");
    let digest = format!("{:x}", Sha256::digest(&bytes));
    tx.execute("INSERT INTO blocks VALUES(?,?,?,?)", params![id, offset, bytes, digest])?;
    let complete = end == info.size;
    if complete {
        if let Err(error) = verify_blocks(&tx,&id,info,None) {
            tx.execute("DELETE FROM blocks WHERE file=?", [&id])?;
            tx.execute("DELETE FROM files WHERE id=?", [&id])?;
            tx.commit()?;
            return Err(error.context("restart incomplete upload"));
        }
    }
    tx.execute("UPDATE files SET received=?,complete=?,updated=? WHERE id=?", params![end,complete,now,id])?;
    tx.commit()?;
    Ok(json!({"id":id,"offset":end,"complete":complete,"verified_sha256":complete.then_some(&info.sha256)}))
}

pub(super) fn list(db: &Connection, g: &Grant, id: Option<&str>, page: u64) -> Result<Value> {
    let mut stmt = db.prepare("SELECT id,name,size,sha,author FROM files
        WHERE project=?1 AND complete AND (?2 IS NULL OR id=?2)
        AND (?3 OR author=?4 OR EXISTS(SELECT 1 FROM readers WHERE file=files.id AND reader=?4))
        ORDER BY updated DESC,id LIMIT 50 OFFSET ?5")?;
    let mut rows = stmt.query(params![g.project_id,id,g.owner == Owner::Coordinator,g.thread_id,page.min(100)*50])?;
    let mut out = vec![];
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let info = FileInfo { name: row.get(1)?, size: row.get(2)?, sha256: row.get(3)? };
        let author: String = row.get(4)?;
        ensure!(identity(&g.project_id,&author,&info)? == id, "artifact metadata corrupted");
        out.push(json!({"id":id,"file":info,"author":author}));
    }
    Ok(Value::Array(out))
}

pub(super) fn get(db: &Connection, g: &Grant, id: &str, offset: u64) -> Result<Value> {
    let entries = list(db,g,Some(id),0)?;
    ensure!(!entries[0].is_null(), "artifact unavailable");
    let (bytes,digest): (Vec<u8>,String) = db.query_row("SELECT bytes,digest FROM blocks WHERE file=? AND pos=?", params![id,offset], |r| Ok((r.get(0)?,r.get(1)?)))?;
    let size = entries[0]["file"]["size"].as_u64().context("missing artifact size")?;
    verify_block(&bytes,&digest,offset,size)?;
    Ok(json!({"file":entries[0]["file"],"data":STANDARD.encode(bytes)}))
}

pub(super) fn share(db: &Connection, g: &Grant, id: &str, reader: &str, allow: bool) -> Result<()> {
    ensure!(g.owner == Owner::Coordinator && !list(db,g,Some(id),0)?[0].is_null(), "artifact unavailable");
    let sql = if allow { "INSERT OR IGNORE INTO readers VALUES(?,?)" } else { "DELETE FROM readers WHERE file=? AND reader=?" };
    db.execute(sql, params![id,reader])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_isolation_and_tampering() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = open(dir.path())?;
        let writer = Grant { owner: Owner::Worker, project_id: "p".into(), thread_id: "w".into() };
        let reader = Grant { thread_id: "r".into(), ..writer.clone() };
        let admin = Grant { owner: Owner::Coordinator, thread_id: "c".into(), ..writer.clone() };
        let outsider = Grant { project_id: "other".into(), ..admin.clone() };
        let data: Vec<u8> = (0..134232).map(|i| i as u8).collect();
        let mut info = FileInfo { name: "review.bundle".into(), size: data.len() as u64, sha256: format!("{:x}", Sha256::digest(&data)) };
        let first = STANDARD.encode(&data[..4096]);
        let last = STANDARD.encode(&data[4096..]);
        put(&mut db,&writer,&info,0,&first)?;
        assert_eq!(list(&db,&admin,None,0)?,json!([]));
        drop(db);
        let mut db = open(dir.path())?;
        assert_eq!(put(&mut db,&writer,&info,0,&first)?["offset"],4096);
        assert!(put(&mut db,&writer,&info,4097,&last).is_err());
        assert!(put(&mut db,&writer,&info,4096,&STANDARD.encode(vec![0u8;data.len()-4096])).is_err());
        put(&mut db,&writer,&info,0,&first)?;
        let done = put(&mut db,&writer,&info,4096,&last)?;
        let id = done["id"].as_str().unwrap();
        drop(db);
        let mut db = open(dir.path())?;
        assert!(get(&db,&outsider,id,0).is_err());
        assert!(get(&db,&reader,id,0).is_err());
        assert!(share(&db,&reader,id,"r",true).is_err());
        share(&db,&admin,id,"r",true)?;
        assert_eq!(get(&db,&reader,id,4096)?["data"],last);
        share(&db,&admin,id,"r",false)?;
        assert!(get(&db,&reader,id,0).is_err());
        assert_eq!(put(&mut db,&writer,&info,0,&STANDARD.encode([0u8;4096]))?,done);
        assert_eq!(get(&db,&admin,id,0)?["data"],first);
        db.execute("UPDATE blocks SET bytes=x'00' WHERE pos=0", [])?;
        assert!(get(&db,&writer,id,0).is_err());
        info.size = LIMIT + 1;
        assert!(put(&mut db,&writer,&info,0,&first).is_err());
        for bad in ["", "/etc/passwd", "..", "../x", ".git", "a/b", "x\n"] {
            assert!(!valid_name(bad));
        }
        Ok(())
    }
}
