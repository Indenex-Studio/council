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
//! Council keeps notes of what those files hold (`Items`), and each block in the database has a stamp that changes
//! with its rows (`store::blocks`). So a backup reads only blocks that changed, and holds the database only briefly.
//!
//! `assemble` turns that back into `council.db` and checks it. Backups made before this have `council.db`
//! itself; those still restore.

use crate::store::{blocks::BLOCK, Store};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::types::{ToSqlOutput, Value, ValueRef};
use rusqlite::{params_from_iter, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const FORMAT: u32 = 2;
const LOG: &str = "events";
const ITEMS: &str = "thread_items";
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
    /// Raw lines of worker output that stayed on the computer, with those of workers deleted since.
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

/// One raw line as a backup keeps it: its columns in `events`.
type LogRow = [Value; 6];

/// The raw lines Council reads back, as far as they were read already. A line never changes, and goes only
/// with its worker or seat, so most of them are read before the copy, a few at a time.
#[derive(Default)]
struct LogRows(HashMap<i64, LogRow>);

impl LogRows {
    fn get(&mut self, c: &Connection, id: i64) -> Result<Option<&LogRow>> {
        if !self.0.contains_key(&id) {
            let mut read = c.prepare_cached(&format!(
                "SELECT id, owner_kind, owner_id, seq, ts, CASE WHEN length(raw)<{LONG_LINE} THEN raw WHEN NOT json_valid(raw) THEN '' ELSE
                   json_object('type', json_extract(raw,'$.type'), 'thread_id', json_extract(raw,'$.thread_id'),
                     'message', substr(coalesce(json_extract(raw,'$.error.message'), json_extract(raw,'$.message'), ''), 1, 4000)) END
                 FROM events WHERE id=?1"
            ))?;
            let row = read.query_row([id], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?])).optional()?;
            if let Some(row) = row {
                self.0.insert(id, row);
            }
        }
        Ok(self.0.get(&id))
    }
}

/// Those `scan` found, and the last of every worker and seat (how a turn ended, and where the numbering
/// goes on). A long last line keeps what is read of it.
fn log_ids(c: &Connection, scan: &LogScan) -> Result<BTreeSet<i64>> {
    let mut ids = scan.keep.clone();
    let mut owners = c.prepare("SELECT 'thread', id FROM threads UNION ALL SELECT 'seat', id FROM seats")?;
    let mut last = c.prepare("SELECT id FROM events WHERE owner_kind=?1 AND owner_id=?2 ORDER BY seq DESC, id DESC LIMIT 1")?;
    let mut rows = owners.query([])?;
    while let Some(r) = rows.next()? {
        let (kind, id): (String, String) = (r.get(0)?, r.get(1)?);
        ids.extend(last.query_row([kind, id], |r| r.get::<_, i64>(0)).optional()?);
    }
    Ok(ids)
}

fn copy_log(from: &Connection, to: &Connection, scan: &LogScan, log: &mut LogRows) -> Result<i64> {
    let mut there = from.prepare("SELECT EXISTS(SELECT 1 FROM events WHERE id=?1)")?;
    let mut write = to.prepare("INSERT INTO events(id, owner_kind, owner_id, seq, ts, raw) VALUES (?,?,?,?,?,?)")?;
    let mut n = 0;
    for id in log_ids(from, scan)? {
        // Gone with a worker that was deleted since.
        if !there.query_row([id], |r| r.get::<_, bool>(0))? {
            continue;
        }
        let row = log.get(from, id)?.context("a raw line is gone")?;
        write.execute(params_from_iter(row))?;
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
        self.save(&rel, data)?;
        self.keep(rel, data.len() as u64);
        Ok(())
    }

    /// It belongs in the backup. A file that isn't kept is deleted from the clone.
    fn keep(&mut self, rel: String, len: u64) {
        self.kept.insert(rel.into());
        self.bytes += len;
    }

    fn save(&self, rel: &str, data: &[u8]) -> Result<()> {
        let to = self.root.join(rel);
        let same = fs::metadata(&to).is_ok_and(|m| m.len() == data.len() as u64) && fs::read(&to).is_ok_and(|b| b == data);
        if !same {
            fs::create_dir_all(to.parent().context("no folder")?)?;
            // Safely on the disk before anything says that it is there (`Items::save`).
            let mut f = fs::File::create(&to)?;
            f.write_all(data)?;
            f.sync_all()?;
        }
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

/// SHA-256 whose state can be saved, so that the sum over all conversations goes on from the last block
/// that is still the same instead of reading everything again.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Sum {
    state: [u32; 8],
    len: u64,
    rest: Vec<u8>,
}

impl Default for Sum {
    fn default() -> Self {
        Self { state: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], len: 0, rest: vec![] }
    }
}

impl Sum {
    fn blocks(&mut self, data: &[u8]) {
        for b in data.chunks_exact(64) {
            sha2::compress256(&mut self.state, std::slice::from_ref(sha2::digest::generic_array::GenericArray::from_slice(b)));
        }
    }
    fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        if !self.rest.is_empty() {
            let n = data.len().min(64 - self.rest.len());
            self.rest.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.rest.len() < 64 {
                return;
            }
            let full = std::mem::take(&mut self.rest);
            self.blocks(&full);
        }
        let whole = data.len() / 64 * 64;
        self.blocks(&data[..whole]);
        self.rest = data[whole..].to_vec();
    }
    fn hex(mut self) -> String {
        let bits = self.len * 8;
        let mut end = std::mem::take(&mut self.rest);
        end.push(0x80);
        end.resize((end.len() + 8).div_ceil(64) * 64 - 8, 0);
        end.extend(bits.to_be_bytes());
        self.blocks(&end);
        self.state.iter().map(|w| format!("{w:08x}")).collect()
    }
}

/// A file as it was written. One that was changed since, or that a power cut damaged, is another.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Written {
    len: u64,
    at: (i64, i64),
}

impl Written {
    fn of(p: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        fs::symlink_metadata(p).ok().filter(|m| m.is_file()).map(|m| Self { len: m.len(), at: (m.mtime(), m.mtime_nsec()) })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Block {
    stamp: i64,
    rows: i64,
    /// Its parts, in order. None for a block whose rows are all gone.
    files: Vec<Written>,
    /// The sum of everything up to and with this block, as far as that is worked out.
    sum: Option<Sum>,
}

fn item_file(block: i64, part: usize) -> String {
    format!("db/items/{block:07}.{part:03}")
}

/// What the files of `db/items` in the clone hold, so that the next backup reads only the blocks of
/// `thread_items` that changed since (see `store::blocks`). It belongs to this database and this clone.
/// Without it, or when a file isn't as it was written, the blocks are read again.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Items(BTreeMap<i64, Block>);

impl Items {
    pub fn load(p: &Path) -> Self {
        fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Call it once the files are safely on the disk (`Done`).
    pub fn save(&self, p: &Path) -> Result<()> {
        let tmp = p.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(self)?)?;
        Ok(fs::rename(tmp, p)?)
    }

    /// Blocks whose files don't hold what the database does, with the stamp each has now. Forgets those that are gone.
    fn changed(&mut self, c: &Connection) -> Result<Vec<(i64, i64)>> {
        let mut st = c.prepare_cached("SELECT block, stamp FROM item_blocks ORDER BY block")?;
        let now: BTreeMap<i64, i64> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let had = self.0.len();
        self.0.retain(|b, _| now.contains_key(b));
        if self.0.len() < had {
            self.0.values_mut().for_each(|k| k.sum = None);
        }
        Ok(now.into_iter().filter(|(b, stamp)| self.0.get(b).is_none_or(|k| k.stamp != *stamp)).collect())
    }

    /// Forget blocks whose files in the clone `d` aren't as they were written. They are read again, and the sum from there on.
    fn check(&mut self, d: &Path) {
        self.0.retain(|b, k| k.files.iter().enumerate().all(|(i, f)| Written::of(&d.join(item_file(*b, i))).as_ref() == Some(f)));
    }

    /// Writes its files, and doesn't keep them yet: the block can change again before the backup is complete.
    fn put(&mut self, out: &Parts<'_>, block: i64, stamp: i64, (rows, data): (i64, Vec<u8>)) -> Result<()> {
        // First: cut off or failing halfway, nothing may say that this block's files are right.
        self.0.remove(&block);
        let mut files = vec![];
        // One conversation entry can be longer than a file may be, so cut anywhere.
        for (i, part) in data.chunks(out.part).enumerate() {
            let rel = item_file(block, i);
            out.save(&rel, part)?;
            files.push(Written::of(&out.root.join(rel)).context("a file is gone")?);
        }
        self.0.insert(block, Block { stamp, rows, files, sum: None });
        Ok(())
    }

    /// The checksum of all files one after another. Reads only from the first one that changed.
    fn sum(&mut self, d: &Path) -> Result<String> {
        let mut sum = Sum::default();
        let mut same = true;
        for (b, k) in &mut self.0 {
            same &= k.sum.is_some();
            if let Some(s) = k.sum.as_ref().filter(|_| same) {
                sum = s.clone();
                continue;
            }
            for (i, f) in k.files.iter().enumerate() {
                let data = fs::read(d.join(item_file(*b, i)))?;
                ensure!(data.len() as u64 == f.len, "{} changed during the backup", item_file(*b, i));
                sum.update(&data);
            }
            k.sum = Some(sum.clone());
        }
        Ok(sum.hex())
    }

    fn rows(&self) -> i64 {
        self.0.values().map(|k| k.rows).sum()
    }
}

/// The rows of one block, one JSON row a line.
fn read_block(c: &Connection, cols: &[String], block: i64) -> Result<(i64, Vec<u8>)> {
    let mut st = c.prepare_cached(&format!("SELECT {} FROM {ITEMS} WHERE rowid>=?1 AND rowid<?2 ORDER BY rowid", cols.join(",")))?;
    let mut rows = st.query([block * BLOCK, (block + 1) * BLOCK])?;
    let (mut n, mut buf) = (0, Vec::new());
    while let Some(r) = rows.next()? {
        let row: Vec<Json> = (0..cols.len()).map(|i| r.get_ref(i).map(to_json)).collect::<rusqlite::Result<_>>()?;
        serde_json::to_writer(&mut buf, &row)?;
        buf.push(b'\n');
        n += 1;
    }
    Ok((n, buf))
}

fn item_columns(c: &Connection) -> Result<Vec<String>> {
    let cols = columns(c, ITEMS)?;
    ensure!(cols[0] == "rowid", "thread_items has no row numbers");
    Ok(cols)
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

/// What a backup was made of.
pub struct Done {
    pub contents: Contents,
    /// Size of its files.
    pub bytes: u64,
    /// `Store::change_count` at the moment it shows.
    pub changes: u64,
}

/// Lets others at the database between two short reads. Without a pause this thread would mostly get it
/// back itself.
fn give_way() {
    std::thread::sleep(std::time::Duration::from_millis(1));
}

/// Write the database into the clone `d`, as it is at one moment.
///
/// Everybody else waits while the database is held, so it is held a little at a time: first everything that
/// is large is read in small steps, and then, in one go, the rest and whatever changed since.
pub fn write(s: &Store, scan: &mut LogScan, items: &mut Items, device: &str, d: &Path, kept: &mut HashSet<PathBuf>) -> Result<Done> {
    let mut out = Parts { root: d, part: PART, kept, bytes: 0 };
    while scan.step(&s.conn(), 500)? {
        give_way();
    }
    let mut log = LogRows::default();
    let ids: Vec<i64> = log_ids(&s.conn(), scan)?.into_iter().collect();
    for ids in ids.chunks(50) {
        let c = s.conn();
        for id in ids {
            log.get(&c, *id)?;
        }
        drop(c);
        give_way();
    }
    items.check(d);
    let cols = item_columns(&s.conn())?;
    let changed = items.changed(&s.conn())?;
    for (block, _) in changed {
        let (stamp, data) = {
            let c = s.conn();
            let Some(stamp) = c.query_row("SELECT stamp FROM item_blocks WHERE block=?1", [block], |r| r.get(0)).optional()? else { continue };
            (stamp, read_block(&c, &cols, block)?)
        };
        items.put(&out, block, stamp, data)?;
        give_way();
    }

    let tmp = d.join("core.tmp");
    let _cleanup = Remove(&tmp);
    let to = scratch_db(&tmp)?;
    to.execute_batch("BEGIN")?;

    #[cfg(test)]
    tests::BEFORE_THE_HOLD.with_borrow_mut(|f| f.take()).inspect(|f| f(s));
    let (changes, late, mut rows, after, versions, contents, item_rows, lines) = {
        // Until the end of this block nothing changes.
        let held = s.conn();
        let c: &Connection = &held;
        let changes = c.total_changes();
        while scan.step(c, 10_000)? {}
        let cols = item_columns(c)?;
        let mut late = vec![];
        for (block, stamp) in items.changed(c)? {
            late.push((block, stamp, read_block(c, &cols, block)?));
        }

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
                LOG => copy_log(c, &to, scan, &mut log)?,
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
        let versions = ["user_version", "application_id"].map(|p| c.pragma_query_value(None, p, |r| r.get::<_, i64>(0)).map(|v| (p, v)));
        let contents = Contents::of(c)?;
        let item_rows: i64 = c.query_row(&format!("SELECT count(*) FROM {ITEMS}"), [], |r| r.get(0))?;
        // Counting the lines themselves goes through an index of hundreds of MB. Numbers aren't given out twice.
        let lines: i64 = c.query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        let had: i64 = late.iter().filter_map(|(b, ..)| items.0.get(b)).map(|k| k.rows).sum();
        if items.rows() - had + late.iter().map(|(.., (n, _))| n).sum::<i64>() != item_rows {
            // A stamp didn't tell of a change. That should never be, and then none of them can be trusted.
            eprintln!("council: the backup reads all conversations again: {item_rows} entries don't match what it has");
            items.0.clear();
            late.clear();
            let stamps: BTreeMap<i64, i64> = items.changed(c)?.into_iter().collect();
            let mut st = c.prepare(&format!("SELECT DISTINCT rowid/{BLOCK} FROM {ITEMS} ORDER BY 1"))?;
            let blocks: Vec<i64> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            for b in blocks {
                // Written at once: all of them together can be more than fits in memory.
                items.put(&out, b, stamps.get(&b).copied().unwrap_or_default(), read_block(c, &cols, b)?)?;
            }
            ensure!(items.rows() == item_rows, "the conversations don't add up");
        }
        (changes, late, rows, after, versions, contents, item_rows, lines)
    };

    for (block, stamp, data) in late {
        items.put(&out, block, stamp, data)?;
    }
    to.execute_batch("COMMIT")?;
    for v in versions {
        let (p, v) = v?;
        to.pragma_update(None, p, v)?;
    }
    to.close().map_err(|(_, e)| e)?;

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
    for (b, k) in &items.0 {
        for (i, f) in k.files.iter().enumerate() {
            out.keep(item_file(*b, i), f.len);
        }
    }
    let items_sha256 = items.sum(d)?;
    rows.insert(ITEMS.into(), item_rows);

    let m = Manifest { format: FORMAT, device: device.into(), contents: contents.clone(), log_lines_left_out: lines - rows[LOG], core_sha256: sha_of(&tmp)?, items_sha256, rows, after };
    out.write("db/manifest.json".into(), &serde_json::to_vec_pretty(&m)?)?;
    Ok(Done { contents, bytes: out.bytes, changes })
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

#[cfg(test)]
#[allow(dead_code)]
mod old;
#[cfg(test)]
mod probe;
