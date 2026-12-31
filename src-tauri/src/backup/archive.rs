//! How the database is laid out in a backup, so that GitHub takes it and each backup adds only what changed.
//!
//! GitHub refuses files over 100 MB, and a real database is several GB. Nearly all of that is `events`,
//! the workers' raw output, line by line. What a conversation shows is in `thread_items`, so a backup
//! carries only the raw lines Council still reads (see `keep_line`), and says so in the manifest.
//!
//! * `db/manifest.json`: what is in it, checksums and row counts, and the SQL to run after the rows.
//! * `db/core/000…`: a SQLite file with every table but `thread_items`, cut in parts.
//! * `db/items/<block>.<part>`: `thread_items`, one JSON row a line, `BLOCK` row numbers to a file. Old blocks
//!   hardly ever change, so git keeps the file it has.
//!
//! `assemble` turns that back into `council.db` and checks it. Backups made before this have `council.db`
//! itself; those still restore.

use anyhow::{bail, ensure, Context, Result};
use rusqlite::types::{ToSqlOutput, Value, ValueRef};
use rusqlite::{params_from_iter, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const FORMAT: u32 = 2;
const LOG: &str = "events";
const ITEMS: &str = "thread_items";
/// Row numbers of `thread_items` in one block.
const BLOCK: i64 = 2000;
/// Largest file written. Well under GitHub's limit, and small enough for git to store as a difference.
const PART: usize = 40 * 1024 * 1024;
/// Raw lines longer than this never carry anything Council reads back whole.
const LONG_LINE: i64 = 64 * 1024;

/// How much a backup (or this computer) holds: enough for a person to tell two of them apart.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Contents {
    pub projects: i64,
    pub chats: i64,
    pub threads: i64,
    /// Chat messages and everything in the workers' conversations.
    pub entries: i64,
    #[serde(default)]
    pub knowledge: i64,
}

impl Contents {
    pub fn of(c: &Connection) -> Result<Self> {
        let n = |sql: &str| -> rusqlite::Result<i64> { c.query_row(sql, [], |r| r.get(0)) };
        Ok(Self {
            projects: n("SELECT count(*) FROM projects")?,
            chats: n("SELECT count(*) FROM chats")?,
            threads: n("SELECT count(*) FROM threads")?,
            entries: n("SELECT (SELECT count(*) FROM messages) + (SELECT count(*) FROM thread_items)")?,
            // Not in the oldest backups.
            knowledge: n("SELECT count(*) FROM knowledge").unwrap_or(0),
        })
    }

    /// Of a database file no program has open.
    pub fn of_file(p: &Path) -> Result<Self> {
        Self::of(&Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
    }

    /// Of a backup checked out into `dir`, assembled or not.
    pub fn of_backup(dir: &Path) -> Result<Self> {
        match manifest(dir)? {
            Some(m) => Ok(m.contents),
            None => Self::of_file(&dir.join("council.db")),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Would putting this in place of `other` lose most of it? Between two that both hold something, a
    /// handful of entries is no measure.
    pub fn much_less_than(&self, other: &Self) -> bool {
        (self.is_empty() && !other.is_empty()) || other.entries >= 100 && self.entries < other.entries / 2
    }
}

impl std::fmt::Display for Contents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = |n: i64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
        write!(f, "{}, {}, {}", n(self.projects, "project"), n(self.threads, "worker"), n(self.entries, "message"))
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    format: u32,
    device: String,
    contents: Contents,
    /// Raw lines of worker output that stayed on the computer.
    log_lines_left_out: i64,
    core_sha256: String,
    items_sha256: String,
    rows: BTreeMap<String, i64>,
    /// Search tables, indexes, triggers and views: made once the rows are in.
    after: Vec<String>,
}

/// Which raw lines a backup carries, and how far that was worked out. Reading them all takes a while on
/// a large database, and lines are only ever added, so each one is looked at once.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct LogScan {
    upto: i64,
    keep: BTreeSet<i64>,
}

impl LogScan {
    pub fn load(p: &Path) -> Self {
        fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, p: &Path) {
        let _ = fs::write(p, serde_json::to_vec(self).unwrap_or_default());
    }

    /// Look at up to `limit` more lines; false when there are none left.
    pub fn step(&mut self, c: &Connection, limit: i64) -> Result<bool> {
        // Another database than last time (its lines end sooner): start over.
        let last: i64 = c.query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        if last < self.upto {
            *self = Self::default();
        }
        let mut st = c.prepare_cached(&format!("SELECT id, {} FROM events WHERE id > ?1 ORDER BY id LIMIT ?2", keep_line()))?;
        let mut rows = st.query([self.upto, limit])?;
        let mut any = false;
        while let Some(r) = rows.next()? {
            any = true;
            self.upto = r.get(0)?;
            if r.get(1)? {
                self.keep.insert(self.upto);
            }
        }
        Ok(any)
    }
}

/// What `store::projects::stream` counts: where a worker's session began, and lines that aren't JSON.
/// (Its last line is read too; `copy_log` adds that one for every worker.)
fn keep_line() -> String {
    format!(
        "CASE WHEN json_valid(raw) THEN instr(raw,'thread.started')>0 AND json_extract(raw,'$.type') IS 'thread.started'
              ELSE length(raw)<{LONG_LINE} END"
    )
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Columns to copy, the row number first where it isn't one of them: full-text search and the order of a
/// conversation go by it.
fn columns(c: &Connection, table: &str) -> Result<Vec<String>> {
    let without_rowid: bool = c.query_row("SELECT wr FROM pragma_table_list WHERE schema='main' AND name=?1", [table], |r| r.get(0))?;
    let mut st = c.prepare("SELECT name, upper(type), pk FROM pragma_table_info(?1)")?;
    let cols: Vec<(String, String, i64)> = st.query_map([table], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let keys: Vec<_> = cols.iter().filter(|c| c.2 > 0).collect();
    let is_key = matches!(keys[..], [(_, t, _)] if t == "INTEGER");
    let mut out: Vec<String> = cols.iter().map(|c| quoted(&c.0)).collect();
    if !without_rowid && !is_key {
        out.insert(0, "rowid".into());
    }
    Ok(out)
}

fn insert_sql(table: &str, cols: &[String]) -> String {
    format!("INSERT INTO {}({}) VALUES ({})", quoted(table), cols.join(","), vec!["?"; cols.len()].join(","))
}

/// Copy the rows of `table` that `rest` picks.
fn copy(from: &Connection, to: &Connection, table: &str, rest: &str, args: &[i64]) -> Result<i64> {
    let cols = columns(from, table)?;
    let mut read = from.prepare(&format!("SELECT {} FROM {} {rest}", cols.join(","), quoted(table)))?;
    let mut write = to.prepare(&insert_sql(table, &cols))?;
    let mut rows = read.query(params_from_iter(args))?;
    let mut n = 0;
    while let Some(r) = rows.next()? {
        for i in 0..cols.len() {
            write.raw_bind_parameter(i + 1, ToSqlOutput::Borrowed(r.get_ref(i)?))?;
        }
        write.raw_execute()?;
        n += 1;
    }
    Ok(n)
}

/// The raw lines Council reads back: those `scan` found, and the last of every worker and seat (how a
/// turn ended, and where the numbering goes on). A long last line keeps what is read of it.
fn copy_log(from: &Connection, to: &Connection, scan: &LogScan) -> Result<i64> {
    let mut ids = scan.keep.clone();
    let mut owners = from.prepare("SELECT 'thread', id FROM threads UNION ALL SELECT 'seat', id FROM seats")?;
    let mut last = from.prepare("SELECT id FROM events WHERE owner_kind=?1 AND owner_id=?2 ORDER BY seq DESC, id DESC LIMIT 1")?;
    let mut rows = owners.query([])?;
    while let Some(r) = rows.next()? {
        let (kind, id): (String, String) = (r.get(0)?, r.get(1)?);
        ids.extend(last.query_row([kind, id], |r| r.get::<_, i64>(0)).optional()?);
    }
    let mut read = from.prepare(&format!(
        "SELECT id, owner_kind, owner_id, seq, ts, CASE WHEN length(raw)<{LONG_LINE} THEN raw WHEN NOT json_valid(raw) THEN '' ELSE
           json_object('type', json_extract(raw,'$.type'), 'thread_id', json_extract(raw,'$.thread_id'),
             'message', substr(coalesce(json_extract(raw,'$.error.message'), json_extract(raw,'$.message'), ''), 1, 4000)) END
         FROM events WHERE id=?1"
    ))?;
    let mut write = to.prepare("INSERT INTO events(id, owner_kind, owner_id, seq, ts, raw) VALUES (?,?,?,?,?,?)")?;
    let mut n = 0;
    for id in ids {
        let mut rows = read.query([id])?;
        // Gone with a worker that was deleted since.
        let Some(r) = rows.next()? else { continue };
        for i in 0..6 {
            write.raw_bind_parameter(i + 1, ToSqlOutput::Borrowed(r.get_ref(i)?))?;
        }
        write.raw_execute()?;
        n += 1;
    }
    Ok(n)
}

/// A dense SQLite file for writing `path` in one go; it is thrown away if anything fails.
fn scratch_db(path: &Path) -> Result<Connection> {
    let _ = fs::remove_file(path);
    let c = Connection::open(path)?;
    c.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA foreign_keys=OFF;")?;
    Ok(c)
}

/// Writes numbered files of at most `part` bytes, leaving alone any that already hold the same.
struct Parts<'a> {
    root: &'a Path,
    part: usize,
    kept: &'a mut HashSet<PathBuf>,
    bytes: u64,
}

impl Parts<'_> {
    fn write(&mut self, rel: String, data: &[u8]) -> Result<()> {
        let to = self.root.join(&rel);
        let same = fs::metadata(&to).is_ok_and(|m| m.len() == data.len() as u64) && fs::read(&to).is_ok_and(|b| b == data);
        if !same {
            fs::create_dir_all(to.parent().context("no folder")?)?;
            fs::write(&to, data)?;
        }
        self.kept.insert(rel.into());
        self.bytes += data.len() as u64;
        Ok(())
    }
}

fn to_json(v: ValueRef<'_>) -> Json {
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    match v {
        ValueRef::Null => Json::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!({"real": f.to_bits()}),
        ValueRef::Text(t) => std::str::from_utf8(t).map_or_else(|_| json!({"text": hex(t)}), |s| json!(s)),
        ValueRef::Blob(b) => json!({"blob": hex(b)}),
    }
}

fn from_json(v: Json) -> Result<Value> {
    let bytes = |h: &Json| -> Result<Vec<u8>> {
        let h = h.as_str().context("not text")?;
        ensure!(h.is_ascii() && h.len() % 2 == 0, "damaged value");
        (0..h.len()).step_by(2).map(|i| Ok(u8::from_str_radix(&h[i..i + 2], 16)?)).collect()
    };
    Ok(match v {
        Json::Null => Value::Null,
        Json::Number(n) => Value::Integer(n.as_i64().context("damaged number")?),
        Json::String(s) => Value::Text(s),
        Json::Object(o) => match o.iter().next() {
            Some((k, v)) if k == "real" => Value::Real(f64::from_bits(v.as_u64().context("damaged number")?)),
            Some((k, v)) if k == "blob" => Value::Blob(bytes(v)?),
            // Text that isn't UTF-8 can't be bound as text; its bytes are kept.
            Some((k, v)) if k == "text" => Value::Text(String::from_utf8_lossy(&bytes(v)?).into_owned()),
            _ => bail!("unknown value"),
        },
        _ => bail!("unknown value"),
    })
}

fn write_items(c: &Connection, out: &mut Parts<'_>) -> Result<(i64, String)> {
    let cols = columns(c, ITEMS)?;
    ensure!(cols[0] == "rowid", "thread_items has no row numbers");
    let mut st = c.prepare(&format!("SELECT {} FROM {ITEMS} ORDER BY rowid", cols.join(",")))?;
    let mut rows = st.query([])?;
    let (mut n, mut sum) = (0, Sha256::new());
    let (mut block, mut part, mut buf) = (0, 0, Vec::new());
    let mut flush = |block: i64, part: i64, data: &[u8]| -> Result<()> {
        sum.update(data);
        out.write(format!("db/items/{block:07}.{part:03}"), data)
    };
    while let Some(r) = rows.next()? {
        let b = r.get::<_, i64>(0)?.div_euclid(BLOCK);
        if b != block {
            if !buf.is_empty() {
                flush(block, part, &buf)?;
            }
            (block, part) = (b, 0);
            buf.clear();
        }
        let row: Vec<Json> = (0..cols.len()).map(|i| r.get_ref(i).map(to_json)).collect::<rusqlite::Result<_>>()?;
        serde_json::to_writer(&mut buf, &row)?;
        buf.push(b'\n');
        // One conversation entry can be longer than a file may be, so cut anywhere.
        while buf.len() >= PART {
            flush(block, part, &buf[..PART])?;
            buf.drain(..PART);
            part += 1;
        }
        n += 1;
    }
    if !buf.is_empty() {
        flush(block, part, &buf)?;
    }
    drop(flush);
    Ok((n, format!("{:x}", sum.finalize())))
}

fn sha_of(p: &Path) -> Result<String> {
    let mut f = fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

/// Write the database into the clone `d`. `c` is held for the whole copy, so it is one moment in time.
/// Returns what it holds and the bytes written.
pub fn write(c: &Connection, scan: &mut LogScan, device: &str, d: &Path, kept: &mut HashSet<PathBuf>) -> Result<(Contents, u64)> {
    while scan.step(c, 10_000)? {}
    let tmp = d.join("core.tmp");
    let _cleanup = Remove(&tmp);
    let to = scratch_db(&tmp)?;
    to.execute_batch("BEGIN")?;

    let mut st = c.prepare("SELECT type, name, sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY rowid")?;
    let all: Vec<(String, String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let (searches, others): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, _, sql)| sql.trim_start().to_ascii_uppercase().starts_with("CREATE VIRTUAL"));
    let mut after = vec![];
    for (_, name, sql) in &searches {
        // Made again from the table it searches. Another kind would need its own rows copied.
        ensure!(sql.contains("fts5") && sql.contains("content='"), "{name} can't be backed up: Council doesn't know how to make it again");
        after.push(sql.clone());
        after.push(format!("INSERT INTO {0}({0}) VALUES ('rebuild')", quoted(name)));
    }
    let own = |t: &str| searches.iter().any(|(_, s, _)| t.strip_prefix(s.as_str()).is_some_and(|r| r.starts_with('_')));
    let mut rows = BTreeMap::new();
    for (kind, name, sql) in &others {
        if kind != "table" {
            continue;
        }
        if own(name) {
            continue;
        }
        to.execute_batch(sql).with_context(|| format!("copying {name}"))?;
        let n = match name.as_str() {
            ITEMS => 0,
            LOG => copy_log(c, &to, scan)?,
            _ => copy(c, &to, name, "", &[]).with_context(|| format!("copying {name}"))?,
        };
        rows.insert(name.clone(), n);
    }
    for want in ["index", "trigger", "view"] {
        after.extend(others.iter().filter(|(kind, ..)| kind == want).map(|(.., sql)| sql.clone()));
    }
    // Numbers that were given out before are not given out again.
    to.execute("DELETE FROM sqlite_sequence", [])?;
    let mut st = c.prepare("SELECT name, seq FROM sqlite_sequence")?;
    let mut seqs = st.query([])?;
    while let Some(r) = seqs.next()? {
        to.execute("INSERT INTO sqlite_sequence(name, seq) VALUES (?1, ?2)", (r.get::<_, String>(0)?, r.get::<_, i64>(1)?))?;
    }
    to.execute_batch("COMMIT")?;
    for p in ["user_version", "application_id"] {
        let v: i64 = c.pragma_query_value(None, p, |r| r.get(0))?;
        to.pragma_update(None, p, v)?;
    }
    to.close().map_err(|(_, e)| e)?;

    let mut out = Parts { root: d, part: PART, kept, bytes: 0 };
    let mut f = fs::File::open(&tmp)?;
    let mut buf = vec![];
    for i in 0.. {
        buf.clear();
        (&mut f).take(out.part as u64).read_to_end(&mut buf)?;
        if buf.is_empty() {
            break;
        }
        out.write(format!("db/core/{i:03}"), &buf)?;
    }
    let (items, items_sha256) = write_items(c, &mut out)?;
    rows.insert(ITEMS.into(), items);

    let contents = Contents::of(c)?;
    let lines: i64 = c.query_row("SELECT count(*) FROM events", [], |r| r.get(0))?;
    let m = Manifest { format: FORMAT, device: device.into(), contents: contents.clone(), log_lines_left_out: lines - rows[LOG], core_sha256: sha_of(&tmp)?, items_sha256, rows, after };
    out.write("db/manifest.json".into(), &serde_json::to_vec_pretty(&m)?)?;
    Ok((contents, out.bytes))
}

struct Remove<'a>(&'a Path);
impl Drop for Remove<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

fn manifest(dir: &Path) -> Result<Option<Manifest>> {
    let b = match fs::read(dir.join("db/manifest.json")) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[derive(Deserialize)]
    struct Head {
        format: u32,
    }
    if serde_json::from_slice::<Head>(&b)?.format > FORMAT {
        bail!("A newer version of Council made that backup. Update Council on this computer first.");
    }
    Ok(Some(serde_json::from_slice(&b)?))
}

/// The files in `dir`, by name.
fn sorted(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(r) => r.map(|e| Ok(e?.path())).collect::<Result<_>>()?,
        // git keeps no empty folder.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e.into()),
    };
    v.sort();
    Ok(v)
}

/// Reads the files one after another, adding up their checksum.
struct Chain {
    files: std::vec::IntoIter<PathBuf>,
    now: Option<fs::File>,
    sum: Sha256,
}
impl Read for Chain {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.now.is_none() {
                let Some(p) = self.files.next() else { return Ok(0) };
                self.now = Some(fs::File::open(p)?);
            }
            let n = self.now.as_mut().unwrap().read(buf)?;
            if n > 0 || buf.is_empty() {
                self.sum.update(&buf[..n]);
                return Ok(n);
            }
            self.now = None;
        }
    }
}

/// Put `council.db` together in a backup checked out into `dir`, and check it against the manifest.
/// Does nothing for a backup that has the database as one file.
pub fn assemble(dir: &Path) -> Result<()> {
    let Some(m) = manifest(dir)? else { return Ok(()) };
    let tmp = dir.join("council.db.part");
    let _cleanup = Remove(&tmp);
    {
        let mut out = fs::File::create(&tmp)?;
        for p in sorted(&dir.join("db/core"))? {
            out.write_all(&fs::read(p)?)?;
        }
        out.sync_all()?;
    }
    ensure!(sha_of(&tmp)? == m.core_sha256, "That backup is damaged (the database doesn't match its checksum)");
    let c = Connection::open(&tmp)?;
    c.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA foreign_keys=OFF; BEGIN;")?;
    let cols = columns(&c, ITEMS)?;
    let mut lines = BufReader::new(Chain { files: sorted(&dir.join("db/items"))?.into_iter(), now: None, sum: Sha256::new() });
    {
        let mut st = c.prepare(&insert_sql(ITEMS, &cols))?;
        let mut line = vec![];
        while lines.read_until(b'\n', &mut line)? > 0 {
            let row: Vec<Json> = serde_json::from_slice(&line).context("That backup is damaged (a conversation can't be read)")?;
            let row: Vec<Value> = row.into_iter().map(from_json).collect::<Result<_>>()?;
            st.execute(params_from_iter(row))?;
            line.clear();
        }
    }
    ensure!(format!("{:x}", lines.into_inner().sum.finalize()) == m.items_sha256, "That backup is damaged (conversations don't match their checksum)");
    for sql in &m.after {
        c.execute_batch(sql).with_context(|| format!("finishing the database: {}", sql.chars().take(80).collect::<String>()))?;
    }
    c.execute_batch("COMMIT")?;
    for (table, want) in &m.rows {
        let n: i64 = c.query_row(&format!("SELECT count(*) FROM {}", quoted(table)), [], |r| r.get(0))?;
        ensure!(n == *want, "That backup is damaged ({table} has {n} rows, not {want})");
    }
    let ok: String = c.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    ensure!(ok == "ok", "That backup is damaged ({ok})");
    c.close().map_err(|(_, e)| e)?;
    fs::File::open(&tmp)?.sync_all()?;
    fs::rename(&tmp, dir.join("council.db"))?;
    fs::remove_dir_all(dir.join("db"))?;
    Ok(())
}

#[cfg(test)]
pub(super) mod tests;
