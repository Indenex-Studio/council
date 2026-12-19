//! A trusted base comes from the host's launcher, never from a cloud message.
//! Import the pack only in a throwaway bare repo. Never fetch, update the
//! launcher, check out worker files or execute hooks from a worker.
use super::{private, Grant, Owner};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::io::Write;
use sha2::{Digest,Sha256};
use crate::{state::AppState,store::Thread};
use super::review_limits::Budget;
use std::path::Path;
use std::process::{Command, Stdio};

/// A pin belongs to one worker, repository and launch branch. Buffered events,
/// old inferred pins and the shared launcher's reflog cannot prove a launch.
pub(crate) fn expected(data: &Path, t: &crate::store::Thread, repo: &str) -> Result<Option<String>> {
    let db = private::open(data)?;
    let row: Option<(String,String,String,Option<String>,String)> = db.query_row(
        "SELECT repo,branch,oid,session,worker_branch FROM worker_launches WHERE project=? AND author=?",
        params![t.project_id,t.id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
    if let Some((original,branch,oid,session,worker_branch)) = row {
        ensure!(original.eq_ignore_ascii_case(repo) && Some(branch.as_str()) == t.base.as_deref()
            && Some(worker_branch.as_str()) == t.branch.as_deref() && session == t.session_id, "Cloud launch identity changed");
        ensure!(valid_oid(&oid), "Invalid launch revision");
        return Ok(Some(oid));
    }
    // Only a never-dispatched initial ticket for this exact target may
    // predate its pin. Repeat this predicate atomically when inserting it.
    let prior: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM captures WHERE project=?1 AND author=?2
        AND ticket NOT IN (SELECT ticket FROM awaiting_launch_pin WHERE repo=?3 COLLATE NOCASE AND base=?4 AND branch=?5)
        UNION ALL SELECT 1 FROM launch_pins WHERE project=?1 AND author=?2
        UNION ALL SELECT 1 FROM cloud_bases WHERE project=?1 AND author=?2)",
        params![t.project_id,t.id,repo,t.base,t.branch],|r|r.get(0))?;
    ensure!(!prior && t.session_id.is_none(),
        "No trusted launch pin. Use Recover launch base on the desktop with independent launch evidence");
    Ok(None)
}

pub(crate) fn valid_oid(oid: &str) -> bool {
    oid.len() == 40 && oid.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(crate) fn record_pin(data: &Path, t: &crate::store::Thread, repo: &str, oid: &str,
                         owner_confirmed: bool) -> Result<()> {
    ensure!(t.cloud && t.kind == "worker" && valid_oid(oid), "Invalid cloud launch");
    let branch = t.base.as_deref().context("Missing launch branch")?;
    let provenance = if owner_confirmed { "desktop-owner" } else { "launch" };
    let db = private::open(data)?;
    let worker = t.branch.as_deref().context("Missing worker branch")?;
    if owner_confirmed {
        ensure!(t.session_id.as_deref().is_some_and(|s| !s.is_empty()), "Missing legacy session");
        let conflict: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM launch_pins WHERE project=?
            AND author=? AND (repo<>? COLLATE NOCASE OR branch<>? OR oid<>? OR (session IS NOT NULL AND session<>?)))",
            params![t.project_id,t.id,repo,branch,oid,t.session_id],|r|r.get(0))?;
        ensure!(!conflict,"Recovery conflicts with an existing launch pin");
    }
    ensure!(db.execute("INSERT INTO worker_launches
        SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9 WHERE ?6='desktop-owner' OR
        (?7 IS NULL AND NOT EXISTS(SELECT 1 FROM captures WHERE project=?1 AND author=?2
            AND ticket NOT IN (SELECT ticket FROM awaiting_launch_pin WHERE repo=?3 COLLATE NOCASE AND base=?4 AND branch=?9)
            UNION ALL SELECT 1 FROM launch_pins WHERE project=?1 AND author=?2
        UNION ALL SELECT 1 FROM cloud_bases WHERE project=?1 AND author=?2))",
        params![t.project_id,t.id,repo,branch,oid,provenance,t.session_id,crate::store::now_ms(),worker])? == 1,
        "Cannot replace a historical launch with a new checkout");
    Ok(())
}

/// Only the first authenticated CLI start may fill in the initially unknown session.
pub(crate) fn bind_session(data: &Path, t: &Thread, session: &str) -> Result<()> {
    ensure!(!session.trim().is_empty() && t.session_id.as_deref().map_or(true,|s|s==session),
        "Unexpected cloud session");
    let db = private::open(data)?;
    ensure!(db.execute("UPDATE worker_launches SET session=?1 WHERE project=?2 AND author=?3
        AND branch=?4 AND worker_branch=?5 AND (session IS NULL OR session=?1)",
        params![session,t.project_id,t.id,t.base,t.branch])? == 1, "Cloud launch or session changed");
    Ok(())
}

pub(crate) fn valid_session(s: &str) -> bool {
    (1..=160).contains(&s.len()) && !s.starts_with('-')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

/// Only called by the native owner confirmation. A crash between databases
/// leaves the dispatch guard closed and permits retry with the same ID only.
pub(crate) fn restore_session(st: &AppState, t: &Thread, ticket: &str, repo: &str, session: &str) -> Result<()> {
    ensure!(t.cloud && t.session_id.is_none() && valid_session(session), "Invalid session recovery");
    let mut db = private::open(&st.paths.data)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(tx.execute("UPDATE worker_launches SET session=?1 WHERE project=?2 AND author=?3
        AND repo=?4 COLLATE NOCASE AND branch=?5 AND worker_branch=?6 AND (session IS NULL OR session=?1)
        AND NOT EXISTS(SELECT 1 FROM cloud_dispatch WHERE ticket=?7 AND unsent IS NOT NULL)
        AND EXISTS(SELECT 1 FROM captures WHERE ticket=?7 AND project=?2 AND author=?3 AND acknowledged=0)",
        params![session,t.project_id,t.id,repo,t.base,t.branch,ticket])? == 1, "Capture or launch identity changed");
    tx.execute("INSERT OR IGNORE INTO recovered_sessions VALUES(?,?)",params![ticket,crate::store::now_ms()])?;
    tx.commit()?;
    st.store.set_thread_session(&t.id,Some(session))?;
    Ok(())
}

/// Keep raw session identifiers out of MCP and the review timeline.
pub(super) fn identity(db: &Connection, g: &Grant) -> Result<Option<String>> {
    let row = db.query_row("SELECT repo,branch,worker_branch,session,oid FROM worker_launches
        WHERE project=? AND author=?", params![g.project_id,g.thread_id], |r| Ok((
            r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
            r.get::<_,String>(3)?,r.get::<_,String>(4)?))).optional()?;
    let Some(fields) = row else { return Ok(None) };
    ensure!(!fields.3.is_empty(), "Missing launch session");
    let bytes = serde_json::to_vec(&(&g.project_id,&g.thread_id,fields))?;
    Ok(Some(format!("{:x}",Sha256::digest(bytes))))
}

pub(super) fn seal_id(launch: &str, ticket: &str, base: &str, head: &str, patch: &str, bundle: &str) -> Result<String> {
    Ok(format!("{:x}",Sha256::digest(serde_json::to_vec(&(launch,ticket,base,head,patch,bundle))?)))
}

pub(crate) fn launcher(data: &Path, project: &str, author: &str) -> std::path::PathBuf {
    data.join("projects").join(project).join("cloud-launchers-v2").join(author)
}

pub(crate) fn launcher_key(data: &Path, project: &str, author: &str) -> Result<String> {
    let db = private::open(data)?;
    db.execute("INSERT OR IGNORE INTO launcher_keys VALUES(?,?,?)",
        params![project,author,uuid::Uuid::new_v4().to_string()])?;
    Ok(db.query_row("SELECT nonce FROM launcher_keys WHERE project=? AND author=?",
        params![project,author],|r|r.get(0))?)
}

pub(crate) fn check_origin(dir: &Path, url: &str) -> Result<()> {
    let origin = git(dir,&["remote","get-url","origin"],Stdio::null())?;
    ensure!(std::str::from_utf8(&origin)?.trim().eq_ignore_ascii_case(url), "Launcher repository changed");
    Ok(())
}

pub(crate) fn complete_tree(dir: &Path, oid: &str) -> Result<bool> {
    ensure!(valid_oid(oid), "Invalid historical revision");
    if git(dir,&["cat-file","-e",&format!("{oid}^{{commit}}")],Stdio::null()).is_err() {
        return Ok(false);
    }
    let objects = git(dir,&["rev-list","--objects","--missing=print","--no-object-names",
        &format!("{oid}^{{tree}}"),"--"],Stdio::null())?;
    Ok(!objects.is_empty() && !objects.split(|b| *b == b'\n').any(|line| line.starts_with(b"?")))
}

pub(crate) fn revision(dir: &Path) -> Result<String> {
    let bytes = git(dir,&["rev-parse","--verify","HEAD^{commit}"],Stdio::null())?;
    let oid = std::str::from_utf8(&bytes)?.trim();
    ensure!(valid_oid(oid), "Invalid launcher revision");
    Ok(oid.to_owned())
}

pub(super) fn base(db: &Connection, source: &Grant) -> Result<Option<String>> {
    Ok(db.query_row("SELECT oid FROM worker_launches WHERE project=? AND author=?",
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
    let launcher = launcher(data,&source.project_id,&source.thread_id);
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
          FROM launch_reviews v JOIN captures c ON c.ticket=v.ticket
          JOIN worker_launches b ON b.project=c.project AND b.author=c.author AND b.oid=v.base
          WHERE c.project=?1 AND c.author=?2 AND c.acknowledged=1
          AND c.rowid=(SELECT max(rowid) FROM captures WHERE project=?1 AND author=?2)",
          params![g.project_id,author], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))
          .optional()?.context("no current verified Git receipt")?;
    let source = Grant { project_id:g.project_id.clone(),thread_id:author.into(),owner:Owner::Worker };
    let sealed: String = db.query_row("SELECT identity FROM sealed_launches WHERE ticket=?",
        [&ticket],|r|r.get(0))?;
    let launch = identity(db,&source)?.context("Missing launch")?;
    ensure!(seal_id(&launch,&ticket,&base,&head,&patch,&bundle)? == sealed, "Sealed launch identity changed");
    for id in [&patch,&bundle] {
        let listed = private::list(db,g,Some(id),0)?;
        ensure!(listed[0]["author"].as_str() == Some(author), "both review files must be shared with this reviewer");
        let info: private::FileInfo = serde_json::from_value(listed[0]["file"].clone())?;
        private::verify_blocks(db,id,&info,None)?;
    }
    Ok(json!({"launch_id":launch,"ticket":ticket,"base":base,"head":head,"patch":patch,"bundle":bundle,"verified_at":at}))
}

pub(crate) fn check_target(st: &AppState, t: &Thread, repo: &str) -> Result<()> {
    let live = st.store.thread(&t.id)?;
    let configured = st.store.project(&live.project_id)?.github_repo.context("Missing cloud repository")?;
    ensure!(live.cloud && live.project_id == t.project_id && live.branch == t.branch && live.base == t.base
        && live.session_id == t.session_id && live.session_id.as_deref().is_some_and(|s| !s.is_empty())
        && configured.eq_ignore_ascii_case(repo)
        && expected(&st.paths.data,&live,repo)?.is_some(), "Cloud publication target changed");
    Ok(())
}

pub(super) fn current_receipt(st: &AppState, g: &Grant, t: &Thread) -> Result<Value> {
    let repo = st.store.project(&t.project_id)?.github_repo.context("Missing cloud repository")?;
    ensure!(g.project_id == t.project_id, "Incorrect review project");
    let value = receipt(&private::open(&st.paths.data)?,g,&t.id)?;
    check_target(st,t,&repo)?;
    Ok(value)
}

pub(crate) fn publication(st: &AppState, t: &Thread, review: &Value, remote: &str) -> Result<()> {
    let g = Grant { owner:Owner::Coordinator, project_id:t.project_id.clone(), thread_id:String::new() };
    let current = current_receipt(st,&g,t)?;
    ensure!(review["passed"] == true && review["receipt"] == current && current["head"] == remote
        && review["commit"] == remote && review["branch"].as_str() == t.branch.as_deref(),
        "publication requires a passing review of this exact capture and matching published HEAD");
    Ok(())
}
