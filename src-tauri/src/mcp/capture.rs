//! Each cloud work turn owns a durable ticket. Only the local host can acknowledge
//! a sealed manifest after verifying every referenced object in the private store.
use super::{cloud_files, private, review, Grant, Owner};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;

const MARK: &str = "COUNCIL_FILE_V2";
const SENDER: &str = include_str!("cloud_sender.py");
pub(crate) const RETRY: &str = "Council capture retry. Only resend the previous snapshot. Do not change the checkout, commit, push or redo the task.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    base: String,
    head: String,
    files: Vec<private::FileInfo>,
}

fn parse(raw: &[u8]) -> Result<Manifest> {
    let m: Manifest = serde_json::from_slice(raw)?;
    let hex = |s: &str| s.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
    for oid in [&m.base, &m.head] {
        ensure!(matches!(oid.len(), 40 | 64) && hex(oid), "invalid commit");
    }
    ensure!((1..=8).contains(&m.files.len()) && m.files[0].name == "changes.patch", "missing Git patch");
    for (i,f) in m.files.iter().enumerate() {
        ensure!(private::valid_name(&f.name) && !m.files[..i].iter().any(|x| x.name == f.name)
            && f.size <= 4*1024*1024 && f.sha256.len() == 64 && hex(&f.sha256), "invalid cloud file");
        if f.size == 0 {
            ensure!(f.sha256 == format!("{:x}", Sha256::digest(b"")), "invalid empty file");
        }
    }
    Ok(m)
}

#[derive(Clone)]
pub(crate) struct Capture {
    data: PathBuf,
    source: Grant,
    ticket: String,
}

pub(crate) fn pending(data: &Path, project: &str, thread: &str) -> Result<Option<Capture>> {
    let db = private::open(data)?;
    let ticket: Option<String> = db.query_row(
        "SELECT ticket FROM captures WHERE project=? AND author=? AND acknowledged=0",
        params![project,thread], |r| r.get(0)).optional()?;
    Ok(ticket.map(|ticket| Capture {
        data: data.into(), ticket,
        source: Grant { owner: Owner::Worker, project_id: project.into(), thread_id: thread.into() },
    }))
}

pub(crate) fn begin(data: &Path, project: &str, thread: &str) -> Result<Capture> {
    let ticket = uuid::Uuid::new_v4().simple().to_string();
    private::open(data)?.execute("INSERT INTO captures(project,author,ticket) VALUES(?,?,?)",
        params![project,thread,ticket])?;
    pending(data,project,thread)?.context("missing capture ticket")
}

pub(crate) fn marked(line: &str) -> bool {
    line.contains(MARK) || line.contains(cloud_files::MARKER)
}

pub(crate) fn can_close(data: &Path, project: &str, thread: &str, has_session: bool) -> Result<bool> {
    let latest: Option<i64> = private::open(data)?.query_row(
        "SELECT acknowledged FROM captures WHERE project=? AND author=? ORDER BY rowid DESC LIMIT 1",
        params![project,thread], |r| r.get(0)).optional()?;
    Ok(match latest {
        Some(1 | -1) => true,
        None => !has_session,
        _ => false,
    })
}

pub(crate) fn abandoned(data: &Path, project: &str, thread: &str) -> Result<bool> {
    Ok(private::open(data)?.query_row("SELECT acknowledged=-1 FROM captures
        WHERE project=? AND author=? ORDER BY rowid DESC LIMIT 1",
        params![project,thread], |r| r.get::<_,bool>(0)).optional()?.unwrap_or(false))
}

/// Prepare the desktop confirmation without manufacturing a pending upload.
/// A pre-upgrade session has no ticket. Its audit ID exists only in memory
/// until the owner confirms and the transaction rechecks the missing history.
pub(crate) fn owner_recovery(data: &Path, t: &crate::store::Thread) -> Result<Capture> {
    ensure!(t.cloud && t.kind == "worker", "Expected a cloud worker");
    if let Some(c) = pending(data,&t.project_id,&t.id)? {
        return Ok(c);
    }
    ensure!(t.session_id.is_some() && !can_close(data,&t.project_id,&t.id,true)?,
        "No pending or missing cloud capture");
    Ok(Capture {
        data:data.into(),
        source:Grant { owner:Owner::Worker, project_id:t.project_id.clone(), thread_id:t.id.clone() },
        ticket:format!("legacy-{}",uuid::Uuid::new_v4().simple()),
    })
}

impl Capture {
    pub(crate) fn ticket(&self) -> &str { &self.ticket }
    pub(crate) fn is_legacy(&self) -> bool { self.ticket.starts_with("legacy-") }

    /// Called only after local owner confirmation, while holding the worker registry lock.
    /// -1 permits removal but is neither a verified receipt nor a passing review.
    pub(crate) fn abandon(&self, reason: &str) -> Result<usize> {
        ensure!((1..=300).contains(&reason.trim().chars().count()), "Give a reason of 1 to 300 characters");
        let mut db = private::open(&self.data)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let g = &self.source;
        if self.is_legacy() {
            ensure!(tx.execute("INSERT INTO captures(project,author,ticket,acknowledged)
                SELECT ?1,?2,?3,-1 WHERE NOT EXISTS
                (SELECT 1 FROM captures WHERE project=?1 AND author=?2)",
                params![g.project_id,g.thread_id,self.ticket])? == 1,
                "Capture history changed during confirmation");
            tx.execute("INSERT INTO abandoned_captures VALUES(?,?,?,?,?,0)",
                params![self.ticket,g.project_id,g.thread_id,crate::store::now_ms(),reason.trim()])?;
            tx.commit()?;
            return Ok(0);
        }
        ensure!(tx.execute("UPDATE captures SET acknowledged=-1,manifest=NULL
            WHERE ticket=? AND project=? AND author=? AND acknowledged=0",
            params![self.ticket,g.project_id,g.thread_id])? == 1, "capture changed during confirmation");
        // Only one pending capture per cloud producer. Never remove completed or shared files.
        tx.execute("DELETE FROM blocks WHERE file IN (SELECT id FROM files WHERE project=? AND author=? AND complete=0)",
            params![g.project_id,g.thread_id])?;
        let n = tx.execute("DELETE FROM files WHERE project=? AND author=? AND complete=0",
            params![g.project_id,g.thread_id])?;
        tx.execute("INSERT INTO abandoned_captures VALUES(?,?,?,?,?,?)",
            params![self.ticket,g.project_id,g.thread_id,crate::store::now_ms(),reason.trim(),n])?;
        tx.commit()?;
        Ok(n)
    }

    pub(crate) fn acknowledged(&self) -> Result<bool> {
        Ok(private::open(&self.data)?.query_row(
            "SELECT acknowledged=1 FROM captures WHERE ticket=? AND project=? AND author=?",
            params![self.ticket,self.source.project_id,self.source.thread_id], |r| r.get(0))?)
    }

    fn raw(&self, db: &Connection) -> Result<Option<Vec<u8>>> {
        Ok(db.query_row("SELECT manifest FROM captures WHERE ticket=? AND project=? AND author=?",
            params![self.ticket,self.source.project_id,self.source.thread_id], |r| r.get(0))?)
    }

    fn id(&self, f: &private::FileInfo) -> Result<String> {
        private::identity(&self.source.project_id,&self.source.thread_id,f)
    }

    pub(crate) fn prompt(&self, base: &str) -> Result<String> {
        let db = private::open(&self.data)?;
        let mut start = 0u64;
        let mut revision = review::base(&db,&self.source)?.unwrap_or_else(|| base.to_string());
        let mut extra = "Append the basenames of all requested private deliverables from ignored .council-tmp/ in stable order. Never include secrets.".to_string();
        if let Some(raw) = self.raw(&db)? {
            let m = parse(&raw)?;
            revision = m.base;
            extra = format!("Require HEAD {} and append exactly these extra basenames in order: {:?}.",
                m.head, m.files.iter().skip(1).filter(|f| f.name != "review.bundle").map(|f| &f.name).collect::<Vec<_>>());
            for f in &m.files {
                let n: u64 = db.query_row("SELECT received FROM files WHERE id=?", [self.id(f)?], |r| r.get(0))
                    .optional()?.unwrap_or(0);
                start += n.div_ceil(3072);
                if n < f.size { break }
            }
        }
        Ok(format!(r#"
Council private capture ticket {}
Before your final answer, after all commits, run the Python 3 sender below from the repository root. Save the script outside tracked files. Use argv, no shell. Arguments after the script are ticket, Git base revision, first chunk, chunk count, then optional extra filenames.
Use {} {:?} {} 4 for the first invocation. {extra}
Repeat with the first chunk increased by the count until the end marker appears. If output is abbreviated, use count 1 and repeat the affected range. Keep all files unchanged until acknowledged. Never paste payloads into messages or publish them. Report limitations honestly. Only Council can confirm receipt.
{}
"#,self.ticket,self.ticket,revision,start,SENDER))
    }

    /// Consume only completed, successful command output. A malformed trailing
    /// line preserves preceding chunks, but cannot seal the snapshot.
    pub(crate) fn event(&self, line: &str) -> Result<Option<String>> {
        let v: Value = serde_json::from_str(line)?;
        let item = &v["item"];
        if v["type"] != "item.completed" || !matches!(item["type"].as_str(),Some("commandExecution"|"command_execution")) {
            return Ok(None);
        }
        let output = item["aggregated_output"].as_str().or_else(|| item["aggregatedOutput"].as_str()).unwrap_or("");
        if !marked(output) { return Ok(None) }
        ensure!(item["status"] == "completed" && item["exit_code"].as_i64().or_else(|| item["exitCode"].as_i64()) == Some(0), "sender failed");
        ensure!(output.len() <= 65536, "oversized capture event");
        let mut db = private::open(&self.data)?;
        let mut lines = output.lines();
        let header = lines.next().context("missing manifest")?;
        let prefix = format!("{MARK} {} ",self.ticket);
        let raw = STANDARD.decode(header.strip_prefix(&format!("{prefix}manifest "))
            .and_then(|s| s.strip_suffix(" COUNCIL_FILE_V2")).context("wrong capture ticket")?)?;
        let m = parse(&raw)?;
        if let Some(base) = review::base(&db,&self.source)? {
            ensure!(base == m.base, "capture does not start at the Council launcher revision");
            if m.head != base {
                ensure!(m.files.iter().any(|f| f.name == "review.bundle"), "missing Git bundle");
            } else {
                ensure!(m.files[0].size == 0, "unchanged HEAD cannot have a patch");
            }
        }
        ensure!(db.execute("UPDATE captures SET manifest=?1 WHERE ticket=?2 AND acknowledged=0 AND (manifest IS NULL OR manifest=?1)",
            params![raw,self.ticket])? == 1, "snapshot changed");
        for f in m.files.iter().filter(|f| f.size == 0) {
            private::put(&mut db,&self.source,f,0,"")?;
        }
        let end = format!("{prefix}end {:x} {MARK}",Sha256::digest(&raw));
        while let Some(frame) = lines.next() {
            if frame == end {
                ensure!(lines.next().is_none(), "trailing output");
                let exact = self.acknowledge(&mut db,&m)?;
                let kind = if exact { "Git objects verified" } else { "file receipt only" };
                return Ok(Some(format!("Private capture verified and saved ({kind}, {} files, ticket {}).",
                    m.files.len(),self.ticket)));
            }
            cloud_files::ingest(&mut db,&self.source,&m.files,frame)?;
        }
        Ok(None)
    }

    fn acknowledge(&self, db: &mut Connection, m: &Manifest) -> Result<bool> {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut patch = Vec::new();
        let mut bundle = Vec::new();
        for f in &m.files {
            let id = self.id(f)?;
            ensure!(!private::list(&tx,&self.source,Some(&id),0)?[0].is_null(), "file incomplete");
            let mut stmt = tx.prepare("SELECT pos,bytes,digest FROM blocks WHERE file=? ORDER BY pos")?;
            let mut rows = stmt.query([id])?;
            let mut hash = Sha256::new();
            let mut pos = 0u64;
            while let Some(row) = rows.next()? {
                let bytes = row.get_ref(1)?.as_blob()?;
                ensure!(row.get::<_,u64>(0)? == pos && row.get::<_,String>(2)? == format!("{:x}",Sha256::digest(bytes)), "damaged block");
                pos += bytes.len() as u64;
                ensure!(pos <= f.size, "oversized stored file");
                match f.name.as_str() {
                    "changes.patch" => patch.extend_from_slice(bytes),
                    "review.bundle" => bundle.extend_from_slice(bytes),
                    _ => {}
                }
                hash.update(bytes);
            }
            ensure!(pos == f.size && format!("{:x}",hash.finalize()) == f.sha256, "incomplete snapshot");
        }
        let exact = m.base != m.head && review::base(&tx,&self.source)?.is_some();
        if exact {
            let info = m.files.iter().find(|f| f.name == "review.bundle").context("missing Git bundle")?;
            review::verify(&self.data,&self.source,&m.base,&m.head,&patch,&bundle)?;
            tx.execute("INSERT INTO isolated_reviews VALUES(?,?,?,?,?,?)",
                params![self.ticket,m.base,m.head,self.id(&m.files[0])?,self.id(info)?,crate::store::now_ms()])?;
        }
        ensure!(tx.execute("UPDATE captures SET acknowledged=1 WHERE ticket=? AND acknowledged=0", [&self.ticket])? == 1, "stale ticket");
        tx.commit()?;
        Ok(exact)
    }
}
