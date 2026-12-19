//! A trusted base comes from the host's launcher, never from a cloud message.
//! Import the pack only in a throwaway bare repo. Never fetch, update the
//! launcher, check out worker files or execute hooks from a worker.
use super::{private, Grant, Owner};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest,Sha256};
use std::io::Write;
use super::review_limits::Budget;
use std::path::Path;
use std::process::{Command, Stdio};

pub(crate) fn pin(data: &Path, project: &str, author: &str, launcher: &Path) -> Result<()> {
    let base = String::from_utf8(git(launcher, &["rev-parse","--verify","HEAD^{commit}"],Stdio::null())?)?;
    private::open(data)?.execute("INSERT OR IGNORE INTO cloud_bases VALUES(?,?,?)",
        params![project,author,base.trim()])?;
    Ok(())
}

/// Legacy tasks predate cloud_bases. A refreshed checkout, a commit timestamp
/// and a worker-provided merge-base are all insufficient evidence. Use the
/// launcher's own branch updates during the original host-observed launch.
pub(crate) fn recover_legacy_base(st: &crate::state::AppState, t: &crate::store::Thread,
                                  launcher: &Path, repo: &str) -> Result<()> {
    let db = private::open(&st.paths.data)?;
    let source = Grant { project_id:t.project_id.clone(),thread_id:t.id.clone(),owner:Owner::Worker };
    if base(&db,&source)?.is_some() { return Ok(()) }
    let start = t.started_at.context("No original launch time")?;
    let first: Option<i64> = st.store.conn().query_row(
        "SELECT min(ts) FROM events WHERE owner_kind='thread' AND owner_id=?", [&t.id], |r|r.get(0))?;
    let end = first.context("No original CLI event")?;
    let branch = t.base.as_deref().context("Missing original base branch")?;
    ensure!(launcher.join(".git").is_dir(), "Missing original launcher");
    let origin = git(launcher,&["config","--local","--get","remote.origin.url"],Stdio::null())?;
    ensure!(std::str::from_utf8(&origin)?.trim().eq_ignore_ascii_case(&format!("https://github.com/{repo}.git")),
        "Launcher repository changed");
    let oid = observed_base(launcher,branch,start,end)?;
    db.execute("INSERT INTO cloud_bases VALUES(?,?,?)",params![t.project_id,t.id,oid])?;
    Ok(())
}

fn observed_base(launcher: &Path, branch: &str, start: i64, end: i64) -> Result<String> {
    ensure!(start > 0 && end >= start, "Invalid original launch interval");
    let reference = format!("refs/heads/{branch}");
    git(launcher,&["check-ref-format",&reference],Stdio::null())?;
    let log = git(launcher,&["reflog","show","--date=raw","--format=%H%x09%gD",&reference],Stdio::null())?;
    let mut candidate: Option<&str> = None;
    for entry in std::str::from_utf8(&log)?.lines() {
        let (oid,selector) = entry.split_once('\t').context("Invalid launcher reflog")?;
        let (_,stamp) = selector.rsplit_once("@{").context("Invalid reflog selector")?;
        let seconds: i64 = stamp.split_whitespace().next().context("Missing reflog time")?.parse()?;
        if !(start/1000..=end/1000).contains(&seconds) { continue }
        ensure!(candidate.map_or(true, |previous| previous == oid), "Ambiguous original launcher revisions");
        candidate = Some(oid);
    }
    let oid = candidate.context("No launcher revision recorded at the original launch")?;
    ensure!(oid.len()==40 && oid.bytes().all(|b| b.is_ascii_hexdigit()),"Invalid launcher revision");
    git(launcher,&["cat-file","-e",&format!("{oid}^{{commit}}")],Stdio::null())?;
    Ok(oid.into())
}

pub(super) fn base(db: &Connection, source: &Grant) -> Result<Option<String>> {
    Ok(db.query_row("SELECT oid FROM cloud_bases WHERE project=? AND author=?",
        params![source.project_id,source.thread_id], |r| r.get(0)).optional()?)
}

fn git(dir: &Path, args: &[&str], input: Stdio) -> Result<Vec<u8>> {
    bounded_git(&Budget::new(),dir,args,input)
}

fn bounded_git(budget: &Budget, dir: &Path, args: &[&str], input: Stdio) -> Result<Vec<u8>> {
    budget.run(Command::new("git").current_dir(dir).env_clear()
        .env("PATH",std::env::var_os("PATH").context("missing PATH")?)
        .env("GIT_CONFIG_NOSYSTEM","1").env("GIT_CONFIG_GLOBAL","/dev/null")
        .env("GIT_ALLOW_PROTOCOL","").env("GIT_NO_LAZY_FETCH","1")
        .env("GIT_TERMINAL_PROMPT","0").env("GIT_NO_REPLACE_OBJECTS","1")
        .args(["-c","core.hooksPath=/dev/null","-c","pack.threads=1","-c","pack.packSizeLimit=0"])
        .args(args).stdin(input)).with_context(||format!("review Git command failed: {}",args[0]))
}

pub(super) fn verify(data: &Path, source: &Grant, trusted: &str, head: &str, patch: &[u8], bundle: &[u8]) -> Result<()> {
    ensure!(trusted.len() == 40 && head.len() == 40 && trusted != head
        && trusted.bytes().chain(head.bytes()).all(|c| c.is_ascii_hexdigit()), "invalid review revision");
    let budget = Budget::new();
    ensure!(bundle.len() <= 4*1024*1024, "excessive bundle");
    let split = bundle.windows(2).position(|w| w == b"\n\n").context("missing bundle header")?;
    let mut lines = bundle[..split].split(|&b| b == b'\n');
    ensure!(lines.next() == Some(b"# v2 git bundle".as_slice())
        && lines.next().and_then(|l| l.split(|&b| b == b' ').next()) == Some(format!("-{trusted}").as_bytes())
        && lines.next() == Some(format!("{head} HEAD").as_bytes()) && lines.next().is_none(),
        "bundle must contain one HEAD and the pinned prerequisite");
    let pack = &bundle[split+2..];
    budget.pack(pack)?;
    let root = private::directory(data,"worker-artifacts")?;
    let temp = tempfile::Builder::new().prefix("verify-").tempdir_in(root)?;
    let dir = temp.path();
    let run = |args: &[&str]| bounded_git(&budget,dir,args,Stdio::null());
    run(&["init","--bare","--quiet","--template="])?;
    // Give the importer only the declared prerequisite and its tree. The
    // launcher may already contain a later checkout, even the submitted HEAD.
    // Force the same depth-one boundary regardless of the launcher's history.
    let launcher = data.join("projects").join(&source.project_id).join("cloud-launcher");
    ensure!(launcher.join(".git").is_dir(), "missing cloud launcher");
    let shallow = dir.join("shallow");
    std::fs::write(&shallow,format!("{trusted}\n"))?;
    let prefix = dir.join("objects/pack/pack");
    bounded_git(&budget,&launcher,&["--shallow-file",shallow.to_str().context("invalid shallow path")?,
        "pack-objects","--revs","--no-use-bitmap-index","--no-reuse-delta","--no-include-tag",
        prefix.to_str().context("invalid pack path")?],std::fs::File::open(&shallow)?.into())?;
    run(&["cat-file","-e",&format!("{trusted}^{{commit}}")])?;
    let input = dir.join("incoming");
    std::fs::File::create(&input)?.write_all(pack)?;
    let imported = bounded_git(&budget,dir,&["index-pack","--strict","--fix-thin","--stdin"],std::fs::File::open(input)?.into())?;
    let oid = std::str::from_utf8(&imported)?.split_whitespace().last().context("no imported pack")?;
    ensure!(oid.len()==40 && oid.bytes().all(|b| b.is_ascii_hexdigit()), "invalid pack index");
    let idx = dir.join("objects/pack").join(format!("pack-{oid}.idx"));
    let index = bounded_git(&budget,dir,&["show-index"],std::fs::File::open(idx)?.into())?;
    ensure!(std::str::from_utf8(&index)?.lines().any(|l| l.split_whitespace().nth(1) == Some(head)),
        "claimed HEAD missing from bundle");
    ensure!(run(&["cat-file","-t",head])?.as_slice() == b"commit\n", "HEAD is not a commit");
    run(&["merge-base","--is-ancestor",trusted,head])?;
    run(&["fsck","--connectivity-only","--no-dangling",head])?;
    let diff = run(&["diff","--no-ext-diff","--no-textconv","--binary","--full-index","--no-color",
        "--no-renames","--no-relative","--src-prefix=a/","--dst-prefix=b/",trusted,head,"--"])?;
    ensure!(diff == patch, "patch differs from verified Git objects");
    budget.check()
}

/// Only the latest capture can be reviewed. Both files must still be readable
/// by this session, including when recording a verdict after a revocation.
pub(super) fn receipt(db: &Connection, g: &Grant, author: &str) -> Result<Value> {
    ensure!(g.thread_id != author, "self review is unavailable");
    let (ticket,base,head,patch,bundle,at): (String,String,String,String,String,i64) =
        db.query_row("SELECT v.ticket,v.base,v.head,v.patch,v.bundle,v.verified_at
          FROM isolated_reviews v JOIN captures c ON c.ticket=v.ticket
          JOIN cloud_bases b ON b.project=c.project AND b.author=c.author AND b.oid=v.base
          WHERE c.project=?1 AND c.author=?2 AND c.acknowledged=1
          AND c.rowid=(SELECT max(rowid) FROM captures WHERE project=?1 AND author=?2)",
          params![g.project_id,author], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))
          .optional()?.context("no current verified Git receipt")?;
    for id in [&patch,&bundle] {
        let listed = private::list(db,g,Some(id),0)?;
        ensure!(listed[0]["author"].as_str() == Some(author), "both review files must be shared with this reviewer");
        let info = &listed[0]["file"];
        let mut stmt = db.prepare("SELECT pos,bytes FROM blocks WHERE file=? ORDER BY pos")?;
        let mut rows = stmt.query([id])?;
        let mut pos = 0u64;
        let mut hash = Sha256::new();
        while let Some(row) = rows.next()? {
            ensure!(row.get::<_,u64>(0)? == pos,"review file has missing blocks");
            let bytes = row.get_ref(1)?.as_blob()?;
            pos += bytes.len() as u64;
            hash.update(bytes);
        }
        ensure!(info["size"] == pos && info["sha256"] == format!("{:x}",hash.finalize()), "review file damaged");
    }
    Ok(json!({"ticket":ticket,"base":base,"head":head,"patch":patch,"bundle":bundle,"verified_at":at}))
}

pub(crate) fn publication(data: &Path, t: &crate::store::Thread, review: &Value, remote: &str) -> Result<()> {
    let g = Grant { owner:Owner::Coordinator, project_id:t.project_id.clone(), thread_id:String::new() };
    let current = receipt(&private::open(data)?,&g,&t.id)?;
    ensure!(review["receipt"] == current && current["head"] == remote,
        "publication requires a passing review of this exact capture and matching published HEAD");
    Ok(())
}
