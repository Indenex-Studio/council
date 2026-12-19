//! Sender-side snapshots. The helper can die or lose SSH after any frame.
//! Commit the bytes before contacting the host and never depend on the worktree
//! during a replay. MCP arguments cannot choose the project, author or data root.
use super::{private::{self, FileInfo, BLOCK, LIMIT}, transfer, Grant, Owner};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

const RETENTION_MS: i64 = 7 * 86_400_000;

fn open(data: &Path) -> Result<Connection> {
    let db = private::database(data,"worker-outbox")?;
    db.execute_batch("
        PRAGMA foreign_keys=ON;
        PRAGMA secure_delete=ON;
        CREATE TABLE IF NOT EXISTS snapshots(
            key TEXT PRIMARY KEY, project TEXT NOT NULL, author TEXT NOT NULL,
            name TEXT NOT NULL, size INTEGER NOT NULL, sha TEXT NOT NULL,
            touched INTEGER NOT NULL, UNIQUE(project,author,name));
        CREATE TABLE IF NOT EXISTS awaiting_receipt(
            snapshot TEXT PRIMARY KEY REFERENCES snapshots(key) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS chunks(
            snapshot TEXT REFERENCES snapshots(key) ON DELETE CASCADE,
            pos INTEGER, bytes BLOB NOT NULL,
            PRIMARY KEY(snapshot,pos)) WITHOUT ROWID;")?;
    Ok(db)
}

fn stage(db: &mut Connection, g: &Grant, root: &Path, name: &str) -> Result<(String, FileInfo)> {
    ensure!(g.owner == Owner::Worker && private::valid_name(name), "invalid upload owner or name");
    let now = crate::store::now_ms();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Scope expiry to this project on this device. Only staging records own
    // chunks here. No cleanup path can unlink a user-supplied filename.
    tx.execute("DELETE FROM snapshots WHERE project=? AND touched<?
        AND NOT EXISTS(SELECT 1 FROM awaiting_receipt WHERE snapshot=snapshots.key)",
        params![g.project_id,now-RETENTION_MS])?;
    let retained = tx.query_row("SELECT key,size,sha FROM snapshots WHERE project=? AND author=? AND name=?",
        params![g.project_id,g.thread_id,name],|r| Ok((r.get::<_,String>(0)?, FileInfo {
            name:name.into(),size:r.get(1)?,sha256:r.get(2)?,
        }))).optional()?;
    if let Some((key,info)) = retained {
        tx.execute("UPDATE snapshots SET touched=? WHERE key=?",params![now,key])?;
        tx.commit()?;
        return Ok((key,info));
    }
    tx.commit()?;

    ensure!(root.is_absolute(), "invalid worktree");
    let mut input = transfer::source(root,name)?;
    let meta = input.metadata()?;
    let size = meta.len();
    ensure!(size <= LIMIT, "file grew past upload limit");
    let key = uuid::Uuid::new_v4().to_string();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (count,reserved): (u64,u64) = tx.query_row(
        "SELECT count(*),coalesce(sum(size),0) FROM snapshots WHERE project=?",
        [&g.project_id], |r| Ok((r.get(0)?,r.get(1)?)))?;
    ensure!(count < 4096 && reserved + size <= 8 * 1024 * 1024 * 1024, "pending upload quota exceeded");
    tx.execute("INSERT INTO snapshots VALUES(?,?,?,?,?,'',?)",
        params![key,g.project_id,g.thread_id,name,size,now])?;
    let mut hash = Sha256::new();
    let mut buf = vec![0;BLOCK];
    let mut pos = 0u64;
    loop {
        let bytes = &mut buf[..BLOCK.min((size-pos) as usize)];
        input.read_exact(bytes)?;
        hash.update(&*bytes);
        tx.execute("INSERT INTO chunks VALUES(?,?,?)",params![key,pos,&*bytes])?;
        pos += bytes.len() as u64;
        if pos == size { break }
    }
    let after = input.metadata()?;
    ensure!(after.len() == size && meta.modified()? == after.modified()?, "source changed during snapshot");
    let sha256 = format!("{:x}",hash.finalize());
    tx.execute("UPDATE snapshots SET sha=? WHERE key=?",params![sha256,key])?;
    tx.commit()?;
    Ok((key,FileInfo { name:name.into(),size,sha256 }))
}

pub(super) fn upload(data: &Path, g: &Grant, root: &Path, name: &str,
                     mut send: impl FnMut(Value) -> Result<Value>) -> Result<Value> {
    let mut db = open(data)?;
    let (key,info) = stage(&mut db,g,root,name)?;
    let id = private::identity(&g.project_id,&g.thread_id,&info)?;
    // Confirm that the current authenticated session still owns the snapshot
    // before releasing any bytes, even when the helper has been relaunched.
    let who = send(json!({"op":"identify","file":info}))?;
    ensure!(who["id"] == id, "upload belongs to a different project or worker");
    let mut offset = 0u64;
    loop {
        let bytes: Vec<u8> = db.query_row("SELECT bytes FROM chunks WHERE snapshot=? AND pos=?",
            params![key,offset], |r| r.get(0)).context("pending upload missing or damaged")?;
        ensure!(bytes.len() == BLOCK.min((info.size-offset) as usize), "damaged snapshot");
        // From this point a lost reply may mean the host committed the file.
        // A retry must never expire the only good copy before checking the host.
        if offset + bytes.len() as u64 == info.size {
            db.execute("INSERT OR IGNORE INTO awaiting_receipt VALUES(?)",[&key])?;
        }
        let reply = send(json!({"op":"put","file":info,"offset":offset,"data":STANDARD.encode(bytes)}))?;
        ensure!(reply["id"] == id, "unexpected upload receipt");
        let next = reply["offset"].as_u64().context("missing offset")?;
        if reply["complete"] == true {
            ensure!(next == info.size && reply["verified_sha256"] == info.sha256,
                "missing verified receipt, original retained on this device");
            // A late acknowledgment must not clear a newer upload of the same name.
            db.execute("DELETE FROM snapshots WHERE key=? AND project=? AND author=? AND sha=?",
                params![key,g.project_id,g.thread_id,info.sha256])?;
            return Ok(json!({"id":id,"file":info}));
        }
        ensure!(next > offset && next < info.size && next % BLOCK as u64 == 0, "invalid upload offset");
        offset = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staged_count(data: &Path) -> Result<(i64,i64)> {
        Ok(open(data)?.query_row("SELECT (SELECT count(*) FROM snapshots), (SELECT count(*) FROM chunks)",
            [],|r| Ok((r.get(0)?,r.get(1)?)))?)
    }

    #[test]
    fn interrupted_upload_survives_scratch_cleanup_and_helper_restart() -> Result<()> {
        let device = tempfile::tempdir()?;
        let server = tempfile::tempdir()?;
        let data = device.path();
        let root = data.join("worktree");
        let scratch = root.join(crate::projects::WORKER_TMP);
        std::fs::create_dir_all(&scratch)?;
        let owner = Grant { project_id:"p".into(),thread_id:"producer".into(),owner:Owner::Worker };
        let bytes: Vec<u8> = (0..BLOCK+134232).map(|i| i as u8).collect();
        std::fs::write(scratch.join("result.bin"),&bytes)?;
        let attempt = upload(data,&owner,&root,"result.bin",|v| {
            if v["offset"] == BLOCK { anyhow::bail!("simulated disconnect"); }
            transfer::receive(server.path(),&owner,v)
        });
        assert!(attempt.is_err());
        assert_eq!(staged_count(data)?,(1,2));
        std::fs::rename(&scratch,data.join("unavailable"))?;
        std::fs::create_dir(&scratch)?;
        assert_eq!(private::list(&private::open(server.path())?,&owner,None,0)?,json!([]));
        for other in [Grant { project_id:"other".into(),..owner.clone() },
                      Grant { thread_id:"other".into(),..owner.clone() }] {
            assert!(upload(data,&other,&root,"result.bin",|_| unreachable!()).is_err());
            assert!(upload(data,&owner,&root,"result.bin",|v| {
                assert_eq!(v["op"],"identify");
                transfer::receive(server.path(),&other,v)
            }).is_err());
        }
        assert_eq!(staged_count(data)?,(1,2));
        let saved = upload(data,&owner,&root,"result.bin",|v| transfer::receive(server.path(),&owner,v))?;
        assert_eq!(staged_count(data)?,(0,0));
        let result = transfer::download(data,saved["id"].as_str().unwrap(),|v| transfer::receive(server.path(),&owner,v))?;
        assert_eq!(std::fs::read(result["path"].as_str().unwrap())?,bytes);
        Ok(())
    }

    #[test]
    fn first_frame_loss_bad_receipt_and_scoped_retention() -> Result<()> {
        let device = tempfile::tempdir()?;
        let data = device.path();
        let scratch = data.join(crate::projects::WORKER_TMP);
        std::fs::create_dir(&scratch)?;
        let owner = Grant { project_id:"p".into(),thread_id:"a".into(),owner:Owner::Worker };
        let other = Grant { project_id:"q".into(),..owner.clone() };
        let bytes = vec![42u8;134232];
        let path = scratch.join("out.bin");
        std::fs::write(&path,&bytes)?;
        for g in [&owner,&other] {
            assert!(upload(data,g,data,"out.bin",|_| anyhow::bail!("offline")).is_err());
        }
        std::fs::write(&path,b"replacement")?;
        assert!(upload(data,&owner,data,"out.bin",|v| {
            if v["op"]=="identify" {
                let f: FileInfo = serde_json::from_value(v["file"].clone())?;
                return Ok(json!({"id":private::identity("p","a",&f)?}));
            }
            assert_eq!(STANDARD.decode(v["data"].as_str().unwrap())?,bytes);
            Ok(json!({"id":"wrong","complete":true,"offset":134232}))
        }).is_err());
        assert_eq!(staged_count(data)?,(2,2));
        open(data)?.execute("UPDATE snapshots SET touched=0",[])?;
        assert!(upload(data,&owner,data,"missing",|_| unreachable!()).is_err());
        assert_eq!(staged_count(data)?,(2,2)); // p may have committed, q is out of scope.
        assert!(upload(data,&other,data,"missing",|_| unreachable!()).is_err());
        assert_eq!(staged_count(data)?,(1,1));
        assert_eq!(open(data)?.query_row("SELECT project FROM snapshots",[],|r|r.get::<_,String>(0))?,"p");
        assert_eq!(std::fs::read(path)?,b"replacement");
        Ok(())
    }

    #[test]
    fn lost_ack_and_host_corruption_preserve_the_last_intact_snapshot() -> Result<()> {
        let device = tempfile::tempdir()?;
        let server = tempfile::tempdir()?;
        let root = device.path();
        let scratch = root.join(crate::projects::WORKER_TMP);
        std::fs::create_dir(&scratch)?;
        let g = Grant { project_id:"p".into(),thread_id:"w".into(),owner:Owner::Worker };
        let bytes = vec![73u8;134232];
        std::fs::write(scratch.join("snapshot.bin"),&bytes)?;
        let lost = upload(root,&g,root,"snapshot.bin",|frame| {
            let reply = transfer::receive(server.path(),&g,frame)?;
            if reply["complete"] == true { anyhow::bail!("lost final acknowledgment"); }
            Ok(reply)
        });
        assert!(lost.is_err());
        std::fs::rename(&scratch,root.join("scratch-gone"))?;
        let host = private::open(server.path())?;
        assert_eq!(host.execute("UPDATE blocks SET bytes=zeroblob(length(bytes))",[])?,1);
        open(root)?.execute("UPDATE snapshots SET touched=0",[])?;
        let retry = || upload(root,&g,root,"snapshot.bin",|frame| transfer::receive(server.path(),&g,frame));
        assert!(retry().is_err());
        assert_eq!(open(root)?.query_row("SELECT bytes FROM chunks",[],|r|r.get::<_,Vec<u8>>(0))?,bytes);
        host.execute("UPDATE blocks SET bytes=?",[&bytes])?;
        assert_eq!(retry()?["file"]["size"],134232);
        assert_eq!(staged_count(root)?,(0,0));
        Ok(())
    }
}
