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
const MAX_SEALS: i64 = 4;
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
    confirmation_revision: Option<i64>,
}

pub(crate) fn pending(data: &Path, project: &str, thread: &str) -> Result<Option<Capture>> {
    let db = private::open(data)?;
    let ticket: Option<String> = db.query_row(
        "SELECT ticket FROM captures WHERE project=? AND author=? AND acknowledged=0",
        params![project,thread], |r| r.get(0)).optional()?;
    Ok(ticket.map(|ticket| Capture {
        data: data.into(), ticket, confirmation_revision:None,
        source: Grant { owner: Owner::Worker, project_id: project.into(), thread_id: thread.into() },
    }))
}

/// A sessionless worker can dispatch exactly once. Even abandonment must not
/// turn a restart or queued message into a second execution of the brief.
pub(crate) fn dispatchable(data: &Path, t: &crate::store::Thread) -> Result<()> {
    if t.session_id.is_none() {
        let prior: bool = private::open(data)?.query_row(
            "SELECT EXISTS(SELECT 1 FROM captures c LEFT JOIN cloud_dispatch d USING(ticket)
                WHERE c.project=? AND c.author=? AND (c.acknowledged<>0 OR d.unsent IS NULL))",
            params![t.project_id,t.id],|r|r.get(0))?;
        ensure!(!prior, "Cloud dispatch already attempted without a session ID. Recover the original session on the desktop or start a separate worker after resolving the capture.");
        let pending = pending(data,&t.project_id,&t.id)?
            .context("Cloud dispatch history missing. Delivery is unknown. Check the original cloud workspace before starting a separate worker.")?;
        ensure!(pending.prepared()?.is_some(),"No proof that the original cloud brief is unsent");
    } else if let Some(c) = pending(data,&t.project_id,&t.id)? {
        c.check_budget(&private::open(data)?)?;
    }
    Ok(())
}

/// The absence of a dispatch row (legacy tickets) never proves non-delivery.
pub(crate) fn prepare(data: &Path, project: &str, thread: &str, first: bool,
    item: Option<&str>, message: &str) -> Result<Capture> {
    prepare_work(data,project,thread,first,item,message,None)
}

/// Commit the request, queue ID and target before any launcher operation.
/// Legacy queue rows alone can never create this evidence.
pub(crate) fn prepare_initial(data: &Path,t: &crate::store::Thread,repo: &str,label: &str,message: &str,item: &str) -> Result<()> {
    ensure!(t.cloud && t.session_id.is_none(),"Invalid new cloud worker");
    if let Some(c) = pending(data,&t.project_id,&t.id)? {
        ensure!(private::open(data)?.query_row("SELECT EXISTS(SELECT 1 FROM awaiting_launch_pin a
            JOIN cloud_dispatch d USING(ticket) JOIN cloud_initial i USING(ticket)
            WHERE a.ticket=? AND a.repo=? AND a.branch=? AND a.base=? AND d.item=? AND d.unsent=? AND i.label=?)",
            params![c.ticket,repo,t.branch,t.base,item,message,label],|r|r.get::<_,bool>(0))?,
            "A different or attempted cloud dispatch is already protected");
        return Ok(());
    }
    let target = (repo,t.base.as_deref().context("Missing launch base")?,
        t.branch.as_deref().context("Missing worker branch")?,label);
    prepare_work(data,&t.project_id,&t.id,true,Some(item),message,Some(target))?;
    Ok(())
}

fn prepare_work(data: &Path, project: &str, thread: &str, first: bool,
    item: Option<&str>, message: &str, target: Option<(&str,&str,&str,&str)>) -> Result<Capture> {
    let ticket = uuid::Uuid::new_v4().simple().to_string();
    let mut db = private::open(data)?;
    let tx = db.transaction()?;
    let insert = if first {
        "INSERT INTO captures(project,author,ticket)
        SELECT ?1,?2,?3 WHERE NOT EXISTS(SELECT 1 FROM captures WHERE project=?1 AND author=?2)"
    } else {
        "INSERT INTO captures(project,author,ticket) VALUES(?,?,?)"
    };
    ensure!(tx.execute(insert,
        params![project,thread,ticket])? == 1,"A previous cloud dispatch requires owner recovery");
    tx.execute("INSERT INTO cloud_dispatch(ticket,item,unsent) VALUES(?,?,?)",params![ticket,item,message])?;
    if let Some((repo,base,branch,label)) = target {
        tx.execute("INSERT INTO cloud_initial VALUES(?,?,?,?,?)",params![ticket,repo,base,branch,label])?;
    }
    tx.commit()?;
    Ok(Capture { data:data.into(),ticket,confirmation_revision:None,source:Grant {
        owner:Owner::Worker,project_id:project.into(),thread_id:thread.into() } })
}

/// Completed legacy sessions have no work turn to dispatch. Allocate only a
/// capture ticket, never an unsent request or a terminal task outcome.
pub(crate) fn completed_ticket(data: &Path,t: &crate::store::Thread) -> Result<Capture> {
    ensure!(t.cloud && t.kind=="worker" && t.status=="done" && t.session_id.is_some(),
        "Expected a completed cloud session");
    let ticket = uuid::Uuid::new_v4().simple().to_string();
    private::open(data)?.execute("INSERT INTO captures(project,author,ticket)
        SELECT ?1,?2,?3 WHERE NOT EXISTS(SELECT 1 FROM captures WHERE project=?1 AND author=?2)",
        params![t.project_id,t.id,ticket])?;
    let c = pending(data,&t.project_id,&t.id)?.context("Capture already resolved")?;
    ensure!(c.prepared()?.is_none(),"Cannot resume unsent work through capture recovery");
    c.check_budget(&private::open(data)?)?;
    Ok(c)
}

#[cfg(test)]
pub(crate) fn fixture_db(data: &Path) -> Result<Connection> { private::open(data) }

#[cfg(test)]
pub(crate) fn begin(data: &Path, project: &str, thread: &str) -> Result<Capture> {
    let ticket = uuid::Uuid::new_v4().simple().to_string();
    private::open(data)?.execute("INSERT INTO captures(project,author,ticket) VALUES(?,?,?)",
        params![project,thread,ticket])?;
    pending(data,project,thread)?.context("missing capture ticket")
}

pub(crate) fn marked(line: &str) -> bool {
    line.contains(MARK) || line.contains(cloud_files::MARKER)
}

pub(crate) fn can_close(data: &Path, project: &str, thread: &str, _has_session: bool) -> Result<bool> {
    let latest: Option<i64> = private::open(data)?.query_row(
        "SELECT acknowledged FROM captures WHERE project=? AND author=? ORDER BY rowid DESC LIMIT 1",
        params![project,thread], |r| r.get(0)).optional()?;
    // A missing session ID does not prove that a legacy dispatch was unsent.
    Ok(matches!(latest, Some(1 | -1)))
}

pub(crate) fn abandoned(data: &Path, project: &str, thread: &str) -> Result<bool> {
    Ok(private::open(data)?.query_row("SELECT acknowledged=-1 FROM captures
        WHERE project=? AND author=? ORDER BY rowid DESC LIMIT 1",
        params![project,thread], |r| r.get::<_,bool>(0)).optional()?.unwrap_or(false))
}

fn revision(db: &Connection, project: &str, author: &str) -> Result<i64> {
    Ok(db.query_row("SELECT revision FROM recovery_revisions WHERE project=? AND author=?",
        params![project,author],|r|r.get(0)).optional()?.unwrap_or(0))
}

pub(crate) fn recovery_started(data: &Path, project: &str, author: &str) -> Result<()> {
    private::open(data)?.execute("INSERT INTO recovery_revisions VALUES(?,?,1)
        ON CONFLICT(project,author) DO UPDATE SET revision=revision+1",params![project,author])?;
    Ok(())
}

/// Prepare the desktop confirmation without manufacturing a pending upload.
/// A pre-upgrade session has no ticket. Its audit ID exists only in memory
/// until the owner confirms and the transaction rechecks the missing history.
pub(crate) fn owner_recovery(data: &Path, t: &crate::store::Thread) -> Result<Capture> {
    ensure!(t.cloud && t.kind == "worker", "Expected a cloud worker");
    let confirmation_revision = Some(revision(&private::open(data)?,&t.project_id,&t.id)?);
    if let Some(mut c) = pending(data,&t.project_id,&t.id)? {
        c.confirmation_revision = confirmation_revision;
        return Ok(c);
    }
    ensure!(!can_close(data,&t.project_id,&t.id,t.session_id.is_some())?,
        "No pending or missing cloud capture");
    Ok(Capture {
        data:data.into(),
        source:Grant { owner:Owner::Worker, project_id:t.project_id.clone(), thread_id:t.id.clone() },
        ticket:format!("legacy-{}",uuid::Uuid::new_v4().simple()),
        confirmation_revision,
    })
}

const UNKNOWN: &str = "Original cloud task outcome unknown. A private capture alone cannot confirm success.";

pub(crate) fn successful(data: &Path, project: &str, thread: &str) -> Result<bool> {
    Ok(private::open(data)?.query_row("SELECT EXISTS(SELECT 1 FROM captures c JOIN cloud_outcomes o
        ON c.ticket=o.ticket WHERE c.project=?1 AND c.author=?2 AND c.acknowledged=1 AND o.error IS NULL
        AND c.rowid=(SELECT max(rowid) FROM captures WHERE project=?1 AND author=?2))",
        params![project,thread],|r|r.get(0))?)
}

pub(crate) fn last_failure(data: &Path, project: &str, thread: &str) -> Result<Option<String>> {
    let db = private::open(data)?;
    Ok(db.query_row("SELECT CASE WHEN o.ticket IS NULL THEN ?3 ELSE o.error END
        FROM captures c LEFT JOIN cloud_outcomes o ON c.ticket=o.ticket
        WHERE c.project=?1 AND c.author=?2 AND c.acknowledged=1
        AND c.rowid=(SELECT max(rowid) FROM captures WHERE project=?1 AND author=?2)",
        params![project,thread,UNKNOWN],|r|r.get::<_,Option<String>>(0)).optional()?.flatten())
}

impl Capture {
    pub(crate) fn initial_label(&self) -> Result<Option<String>> {
        Ok(private::open(&self.data)?.query_row("SELECT label FROM cloud_initial WHERE ticket=?",
            [&self.ticket],|r|r.get(0)).optional()?)
    }

    pub(crate) fn prepared(&self) -> Result<Option<(String,Option<String>)>> {
        Ok(private::open(&self.data)?.query_row(
            "SELECT unsent,item FROM cloud_dispatch JOIN captures USING(ticket)
             WHERE ticket=? AND acknowledged=0 AND unsent IS NOT NULL",
            [&self.ticket],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)
    }

    // Commit uncertainty before crossing the process boundary. Only a positive
    // rejection without any output permits putting this request back.
    pub(crate) fn transition(&self,item: Option<&str>,from: Option<&str>,to: Option<&str>) -> Result<()> {
        ensure!(private::open(&self.data)?.execute(
            "UPDATE cloud_dispatch SET unsent=?1 WHERE ticket=?2 AND item IS ?3 AND unsent IS ?4
             AND EXISTS(SELECT 1 FROM captures WHERE ticket=?2 AND acknowledged=0)",
            params![to,self.ticket,item,from])?==1,"Cloud dispatch state changed");
        Ok(())
    }

    /// Only the work turn writes this. Capture-only turns never replace it.
    pub(crate) fn record_task(&self, error: Option<&str>) -> Result<()> {
        private::open(&self.data)?.execute("INSERT OR IGNORE INTO cloud_outcomes VALUES(?,?,?)",
            params![self.ticket,error,crate::store::now_ms()])?;
        Ok(())
    }

    pub(crate) fn task_error(&self) -> Result<Option<String>> {
        Ok(private::open(&self.data)?.query_row("SELECT error FROM cloud_outcomes WHERE ticket=?",
            [&self.ticket],|r|r.get::<_,Option<String>>(0)).optional()?.unwrap_or_else(||Some(UNKNOWN.into())))
    }

    fn check_budget(&self, db: &Connection) -> Result<()> {
        let used = db.query_row("SELECT attempts FROM seal_attempts WHERE ticket=?",
            [&self.ticket],|r|r.get::<_,i64>(0)).optional()?.unwrap_or(0);
        ensure!(used < MAX_SEALS, "Verification attempt limit reached. Capture remains protected for desktop recovery.");
        Ok(())
    }

    pub(crate) fn ticket(&self) -> &str { &self.ticket }
    pub(crate) fn is_legacy(&self) -> bool { self.ticket.starts_with("legacy-") }

    /// Called only after local owner confirmation, while holding the worker registry lock.
    /// -1 permits removal but is neither a verified receipt nor a passing review.
    pub(crate) fn abandon(&self, reason: &str) -> Result<usize> {
        ensure!((1..=300).contains(&reason.trim().chars().count()), "Give a reason of 1 to 300 characters");
        let mut db = private::open(&self.data)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let g = &self.source;
        ensure!(self.confirmation_revision==Some(revision(&tx,&g.project_id,&g.thread_id)?),
            "Recovery activity changed during confirmation. Inspect the pending capture again.");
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
        tx.execute("DELETE FROM cloud_dispatch WHERE ticket=?", [&self.ticket])?;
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
        self.check_budget(&db)?;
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
            private::stage_cloud(&mut db,&self.source,f,0,"")?;
        }
        let end = format!("{prefix}end {:x} {MARK}",Sha256::digest(&raw));
        while let Some(frame) = lines.next() {
            if frame == end {
                ensure!(lines.next().is_none(), "trailing output");
                let exact = self.acknowledge(&mut db,&raw,&m,|patch,bundle|
                    review::verify(&self.data,&self.source,&m.base,&m.head,patch,bundle))?;
                let kind = if exact { "Git objects verified" } else { "file receipt only" };
                return Ok(Some(format!("Private capture verified and saved ({kind}, {} files, ticket {}).",
                    m.files.len(),self.ticket)));
            }
            cloud_files::ingest(&mut db,&self.source,&m.files,frame)?;
        }
        Ok(None)
    }

    fn acknowledge(&self, db: &mut Connection, raw: &[u8], m: &Manifest,
                   verify: impl FnOnce(&[u8], &[u8]) -> Result<()>) -> Result<bool> {
        let g = &self.source;
        let pinned = review::base(db,g)?;
        let launch = review::identity(db,g)?;
        ensure!(pinned.as_ref().map_or(true, |oid| oid == &m.base), "changed base");
        let exact = m.base != m.head && pinned.is_some();
        let mut verifier = Some(verify);
        // Reject incomplete submissions cheaply. Charge the ticket in a
        // separate durable statement before scanning bytes or running Git.
        for f in &m.files {
            let ready: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM files WHERE id=? AND complete=1)",
                [self.id(f)?],|r|r.get(0))?;
            ensure!(ready, "incomplete capture");
        }
        ensure!(db.execute("INSERT INTO seal_attempts(ticket,attempts)
            SELECT ticket,1 FROM captures WHERE ticket=?1 AND project=?2 AND author=?3
                AND manifest=?4 AND acknowledged=0
            ON CONFLICT(ticket) DO UPDATE SET attempts=attempts+1 WHERE attempts<?5",
            params![self.ticket,g.project_id,g.thread_id,raw,MAX_SEALS])? == 1,
            "Stale capture or verification attempt limit reached");
        let version = |conn: &Connection| conn.query_row("PRAGMA data_version",[],|r|r.get::<_,i64>(0));
        // This connection makes no writes until the seal. Another connection's
        // commit invalidates the byte scan, even if metadata stayed unchanged.
        for _ in 0..3 {
            let before = version(db)?;
            let mut patch = Vec::new();
            let mut bundle = Vec::new();
            for f in &m.files {
                let copy = match f.name.as_str() {
                    "changes.patch" => Some(&mut patch),
                    "review.bundle" => Some(&mut bundle),
                    _ => None,
                };
                private::verify_blocks(db,&self.id(f)?,f,copy)?;
            }
            if exact {
                // No SQLite statement or transaction spans the Git subprocesses.
                // A rescan authenticates the same bytes against the sealed hashes.
                if let Some(run) = verifier.take() { run(&patch,&bundle)?; }
            }
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if version(&tx)? != before { continue }
            ensure!(review::base(&tx,g)? == pinned && review::identity(&tx,g)? == launch,
                "launch changed during verification");
            for f in &m.files {
                let valid: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM files
                    WHERE id=? AND project=? AND author=? AND name=? AND size=? AND sha=? AND received=size AND complete=1)",
                    params![self.id(f)?,g.project_id,g.thread_id,f.name,f.size,f.sha256],|r|r.get(0))?;
                ensure!(valid, "capture file changed or incomplete");
            }
            ensure!(tx.execute("UPDATE captures SET acknowledged=1
                WHERE ticket=?1 AND project=?2 AND author=?3 AND manifest=?4 AND acknowledged=0
                AND rowid=(SELECT max(rowid) FROM captures WHERE project=?2 AND author=?3)",
                params![self.ticket,g.project_id,g.thread_id,raw])? == 1, "stale ticket");
            if exact {
                let info = m.files.iter().find(|f| f.name == "review.bundle").context("missing Git bundle")?;
                let sealed = review::seal_id(launch.as_deref().context("Missing launch binding")?,
                    &self.ticket,&m.base,&m.head,&self.id(&m.files[0])?,&self.id(info)?)?;
                tx.execute("INSERT INTO sealed_launches VALUES(?,?)",params![self.ticket,sealed])?;
                tx.execute("INSERT INTO launch_reviews VALUES(?,?,?,?,?,?)",
                    params![self.ticket,m.base,m.head,self.id(&m.files[0])?,self.id(info)?,crate::store::now_ms()])?;
            }
            tx.commit()?;
            return Ok(exact);
        }
        anyhow::bail!("artifact store changed repeatedly, retry capture")
    }
}
