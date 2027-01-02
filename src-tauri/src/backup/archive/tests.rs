use super::*;

/// A database with something of everything a backup has to bring back.
pub(crate) fn filled(path: &Path, workers: i64, items_each: i64) -> Store {
    let s = Store::open(path).unwrap();
    let c = s.conn();
    c.execute_batch(&format!(
        "PRAGMA foreign_keys=OFF; BEGIN;
         INSERT INTO projects(id,name,created_at) VALUES('p','Project',1);
         INSERT INTO chats(id,project_id,kind,title,created_at) VALUES('c','p','project','Chat',1);
         INSERT INTO messages(id,chat_id,speaker,text,created_at) VALUES('m1','c','user','Hello \u{1F600} ''quoted''\n',1),('m2','c','seat',CAST(x'61006200' AS TEXT),2);
         INSERT INTO meta(key,value) VALUES('odd', x'00ff10');
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{workers})
           INSERT INTO threads(id,project_id,title,task,backend,profile,status,session_id,created_by) SELECT 't'||i,'p','Worker '||i,'do it','codex','x','done','s'||i,'user' FROM n;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{workers}*{items_each})
           INSERT INTO thread_items(id,thread_id,kind,text,data,created_at) SELECT 'i'||i,'t'||(1+i/{items_each}%{workers}),'assistant','said '||i,json_object('n',i,'x',hex(randomblob(20))),i FROM n;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<50)
           INSERT INTO knowledge(id,project_id,kind,title,body,by_label,created_at,updated_at) SELECT 'k'||i,'p','note','Title '||i,'walrus number'||i,'me',i,i FROM n;
         DELETE FROM knowledge WHERE id IN ('k3','k4'); DELETE FROM thread_items WHERE id='i7';
         COMMIT; PRAGMA foreign_keys=ON;"
    )).unwrap();
    drop(c);
    for t in 1..=workers {
        let id = format!("t{t}");
        let big = format!("{{\"type\":\"item.completed\",\"text\":\"thread.started {}\"}}", "x".repeat(3000));
        s.add_events("thread", &id, &[format!("{{\"type\":\"thread.started\",\"thread_id\":\"s{t}\"}}"), big.clone(), big, "{\"type\":\"turn.failed\",\"error\":{\"message\":\"it broke\"}}".into()]).unwrap();
    }
    s
}

/// Every row of every table, row numbers included, and everything that defines the database.
pub(crate) fn dump(c: &Connection) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let mut st = c.prepare("SELECT type||' '||name, coalesce(sql,'') FROM sqlite_master").unwrap();
    let all: Vec<(String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
    for (name, sql) in all {
        if let Some(t) = name.strip_prefix("table ").filter(|t| !t.starts_with("knowledge_fts") && *t != LOG) {
            let cols = columns(c, t).unwrap();
            let mut st = c.prepare(&format!("SELECT {} FROM {} ORDER BY 1,2", cols.join(","), quoted(t))).unwrap_or_else(|_| c.prepare(&format!("SELECT {} FROM {}", cols.join(","), quoted(t))).unwrap());
            let rows = st.query_map([], |r| (0..cols.len()).map(|i| r.get_ref(i).map(|v| format!("{v:?}"))).collect::<rusqlite::Result<Vec<_>>>()).unwrap();
            let mut rows: Vec<String> = rows.map(|r| r.unwrap().join("|")).collect();
            rows.sort();
            out.insert(format!("rows {t}"), rows);
        }
        out.insert(name, vec![sql]);
    }
    out.insert("version".into(), vec![c.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap().to_string()]);
    out
}

fn export(s: &Store, d: &Path) -> (HashSet<PathBuf>, Contents) {
    let mut kept = HashSet::new();
    let done = write(s, &mut LogScan::default(), &mut Items::default(), "desk", d, &mut kept).unwrap();
    (kept, done.contents)
}

pub(crate) fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()));
        } else {
            fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

#[test]
fn a_restored_database_is_the_same() {
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 12, 700);
    let d = t.path().join("backup");
    fs::create_dir_all(&d).unwrap();
    let (kept, contents) = export(&s, &d);
    assert!(!d.join("core.tmp").exists() && !d.join("council.db").exists());
    assert!(kept.contains(Path::new("db/core/000")) && kept.contains(Path::new("db/items/0000003.000")), "{kept:?}");
    assert_eq!(contents, Contents { projects: 1, chats: 1, threads: 12, entries: 8401, knowledge: 48 });
    assert_eq!(Contents::of_backup(&d).unwrap(), contents);

    assemble(&d).unwrap();
    assert!(!d.join("db").exists() && !d.join("council.db.part").exists());
    assert_eq!(Contents::of_backup(&d).unwrap(), contents);
    let raw = Connection::open(d.join("council.db")).unwrap();
    assert_eq!(dump(&raw), dump(&s.conn()));
    drop(raw);

    // Council opens it, reads its workers the same, finds things in search, and goes on from there.
    let back = Store::open(&d.join("council.db")).unwrap();
    for i in 1..=12 {
        let id = format!("t{i}");
        assert_eq!(serde_json::to_value(back.thread(&id).unwrap()).unwrap(), serde_json::to_value(s.thread(&id).unwrap()).unwrap());
        assert_eq!(back.event_count(&id), 2, "where it began and how it ended");
    }
    let found = |s: &Store| -> Vec<i64> {
        let c = s.conn();
        let mut st = c.prepare("SELECT rowid FROM knowledge_fts WHERE knowledge_fts MATCH 'walrus' ORDER BY rowid").unwrap();
        let v = st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        v
    };
    assert_eq!(found(&back).len(), 48);
    assert_eq!(found(&back), found(&s));
    let next = |s: &Store| {
        s.add_events("thread", "t1", &["{}".into()]).unwrap();
        s.conn().query_row("SELECT max(id), max(seq) FROM events WHERE owner_id='t1'", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).unwrap()
    };
    assert_eq!(next(&back), next(&s), "numbering goes on where it was");
}

#[test]
fn raw_output_stays_out_whatever_its_size() {
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 2, 5);
    let long = |kind: &str, what: &str| format!("{{\"type\":\"{kind}\",\"error\":{{\"message\":\"{what}\"}},\"pad\":\"{}\"}}", "y".repeat(3_000_000));
    s.add_events("thread", "t1", &[long("item", "a"), "not json".into(), long("item", "b"), long("turn.failed", "it broke")]).unwrap();
    let d = t.path().join("backup");
    fs::create_dir_all(&d).unwrap();
    let mut kept = HashSet::new();
    let bytes = write(&s, &mut LogScan::default(), &mut Items::default(), "desk", &d, &mut kept).unwrap().bytes;
    assert!(bytes < 2_000_000, "{bytes}");
    assemble(&d).unwrap();
    let back = Store::open(&d.join("council.db")).unwrap();
    let last: String = back.conn().query_row("SELECT raw FROM events WHERE owner_id='t1' ORDER BY seq DESC LIMIT 1", [], |r| r.get(0)).unwrap();
    let last: Json = serde_json::from_str(&last).unwrap();
    assert_eq!((last["type"].as_str(), last["message"].as_str()), (Some("turn.failed"), Some("it broke")));
    let odd: i64 = back.conn().query_row("SELECT count(*) FROM events WHERE raw='not json'", [], |r| r.get(0)).unwrap();
    assert_eq!(odd, 1);
}

/// What the next backup adds is what changed since, not everything again.
#[test]
fn unchanged_conversations_keep_their_files() {
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 5, 2000);
    let d = t.path().join("backup");
    fs::create_dir_all(&d).unwrap();
    export(&s, &d);
    let files = |d: &Path| -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
        ["core", "items"].iter().flat_map(|p| sorted(&d.join("db").join(p)).unwrap()).map(|p| (p.clone(), (fs::read(&p).unwrap(), fs::metadata(&p).unwrap().modified().unwrap()))).collect()
    };
    let before = files(&d);
    export(&s, &d);
    assert_eq!(files(&d), before, "nothing changed, nothing written");
    s.conn().execute("INSERT INTO thread_items(id,thread_id,kind,text,created_at) VALUES('new','t1','user','one more',5)", []).unwrap();
    s.conn().execute("UPDATE thread_items SET text='edited' WHERE id='i2500'", []).unwrap();
    export(&s, &d);
    let after = files(&d);
    let changed: Vec<_> = after.iter().filter(|(p, v)| before.get(*p) != Some(v)).filter_map(|(p, _)| p.strip_prefix(d.join("db/items")).ok()).map(|p| p.display().to_string()).collect();
    assert_eq!(changed, ["0000001.000", "0000005.000"]);
}

#[test]
fn a_huge_entry_is_cut_in_parts_and_put_back() {
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 1, 3);
    let huge = "é\"\n".repeat(PART / 4);
    s.conn().execute("INSERT INTO thread_items(id,thread_id,kind,text,created_at) VALUES('huge','t1','tool',?1,5)", [&huge]).unwrap();
    let d = t.path().join("backup");
    fs::create_dir_all(&d).unwrap();
    let (kept, _) = export(&s, &d);
    assert!(kept.contains(Path::new("db/items/0000000.001")));
    assert!(kept.iter().all(|p| fs::metadata(d.join(p)).unwrap().len() <= PART as u64));
    assemble(&d).unwrap();
    let c = Connection::open(d.join("council.db")).unwrap();
    assert!(c.query_row("SELECT text FROM thread_items WHERE id='huge'", [], |r| r.get::<_, String>(0)).unwrap() == huge);
}

#[test]
fn a_damaged_or_newer_backup_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 3, 1000);
    let good = t.path().join("good");
    fs::create_dir_all(&good).unwrap();
    export(&s, &good);
    type Harm = fn(&Path);
    let harms: [(&str, Harm); 5] = [
        ("database", |d| { let p = d.join("db/core/000"); let mut b = fs::read(&p).unwrap(); b[5000] ^= 1; fs::write(p, b).unwrap(); }),
        ("conversations", |d| { let p = d.join("db/items/0000000.000"); let b = fs::read_to_string(&p).unwrap().replacen("said 5", "said 6", 1); fs::write(p, b).unwrap(); }),
        ("conversations", |d| fs::remove_file(d.join("db/items/0000001.000")).unwrap()),
        ("damaged", |d| fs::remove_file(d.join("db/core/000")).unwrap()),
        ("newer version", |d| { let p = d.join("db/manifest.json"); let b = fs::read_to_string(&p).unwrap().replacen("\"format\": 2", "\"format\": 3", 1); fs::write(p, b).unwrap(); }),
    ];
    for (i, (want, harm)) in harms.into_iter().enumerate() {
        let d = t.path().join(format!("bad{i}"));
        copy_dir(&good, &d);
        harm(&d);
        let e = format!("{:#}", assemble(&d).unwrap_err());
        assert!(e.contains(want), "{i}: {e}");
        assert!(!d.join("council.db").exists() && !d.join("council.db.part").exists(), "{i}");
    }
    assemble(&good).unwrap();
}

/// Each raw line is looked at once, also across restarts, and a replaced database starts over.
#[test]
fn raw_lines_are_scanned_once() {
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 3, 2);
    let f = t.path().join("scan.json");
    let mut scan = LogScan::default();
    while scan.step(&s.conn(), 5).unwrap() {}
    assert_eq!((scan.upto, scan.keep.len()), (12, 3));
    scan.save(&f);
    let mut scan = LogScan::load(&f);
    assert!(!scan.step(&s.conn(), 5).unwrap());
    let other = filled(&t.path().join("other.db"), 1, 2);
    while scan.step(&other.conn(), 5).unwrap() {}
    assert_eq!((scan.upto, scan.keep.len()), (4, 1));
}

/// Bytes this process has asked the disk or its cache for.
fn bytes_read() -> u64 {
    fs::read_to_string("/proc/self/io").unwrap().lines().find_map(|l| l.strip_prefix("rchar: ")).unwrap().parse().unwrap()
}

/// `cargo test --lib archive::tests::measure -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, not a check"]
fn measure() {
    let t = tempfile::tempdir().unwrap();
    let s = Store::open(&t.path().join("live.db")).unwrap();
    s.conn().execute_batch(
        "PRAGMA foreign_keys=OFF; BEGIN;
         INSERT INTO projects(id,name,created_at) VALUES('p','Project',1);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<2000)
           INSERT INTO threads(id,project_id,title,task,backend,profile,status,session_id,created_by,cloud,cloud_phase,generation,started_at)
           SELECT 'worker-with-a-long-id-like-a-uuid-'||i,'p','Worker '||i,hex(randomblob(1700)),'codex','edit_in_worktree','done','s'||i,'user',i%6=0,'sent',1,1 FROM n;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<200000)
           INSERT INTO thread_items(id,thread_id,kind,text,data,created_at)
           SELECT 'item-with-a-long-id-like-a-uuid-'||i,'worker-with-a-long-id-like-a-uuid-'||(1+i/100),CASE i%4 WHEN 0 THEN 'assistant' WHEN 1 THEN 'system' ELSE 'tool' END,hex(randomblob(300)),json_object('x',hex(randomblob(800))),i FROM n;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<1000000)
           INSERT INTO events(owner_kind,owner_id,seq,ts,raw) SELECT 'thread','worker-with-a-long-id-like-a-uuid-'||(1+i%2000),1+i/2000,1,
             CASE WHEN i<2000 THEN json_object('type','thread.started','thread_id','s'||(1+i%2000)) ELSE json_object('type','item.completed','x',hex(randomblob(500))) END FROM n;
         COMMIT; PRAGMA foreign_keys=ON;").unwrap();
    let time = |what: &str, f: &mut dyn FnMut()| {
        let (at, before) = (std::time::Instant::now(), bytes_read());
        f();
        eprintln!("{what:<40} {:>8.3} s {:>10.1} MB read", at.elapsed().as_secs_f64(), (bytes_read() - before) as f64 / 1e6);
    };
    for _ in 0..3 { time("Store::threads", &mut || { s.threads(None).unwrap(); }); }
    time("count(*) events", &mut || { s.conn().query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0)).unwrap(); });
    let d = t.path().join("backup");
    fs::create_dir_all(&d).unwrap();
    let mut scan = LogScan::default();
    time("scan the raw lines", &mut || while scan.step(&s.conn(), 500).unwrap() {});
    let mut items = Items::default();
    for what in ["first backup", "nothing changed", "a few changes"] {
        let (done, longest) = (std::sync::atomic::AtomicBool::new(false), std::sync::Mutex::new(std::time::Duration::ZERO));
        // How long somebody else waits for the database meanwhile.
        std::thread::scope(|scope| {
            scope.spawn(|| while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let at = std::time::Instant::now();
                drop(s.conn());
                let mut l = longest.lock().unwrap();
                *l = at.elapsed().max(*l);
                drop(l);
                std::thread::sleep(std::time::Duration::from_micros(200));
            });
            time(what, &mut || { write(&s, &mut scan, &mut items, "desk", &d, &mut HashSet::new()).unwrap(); });
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        eprintln!("{:<40} {:>8.3} s", "  longest wait for the database", longest.lock().unwrap().as_secs_f64());
        s.conn().execute("INSERT INTO thread_items(id,thread_id,kind,text,created_at) VALUES(?1,'worker-with-a-long-id-like-a-uuid-1','user','one more',5)", [what]).unwrap();
    }
}

fn copies(t: &Path, d: &Path, n: &mut i32) -> BTreeMap<String, Vec<String>> {
    *n += 1;
    let to = t.join(format!("restored{n}"));
    copy_dir(d, &to);
    assemble(&to).unwrap();
    dump(&Connection::open(to.join("council.db")).unwrap())
}

/// The sum over the conversations is the ordinary SHA-256 that every Council since 0.12.0 checks.
#[test]
fn the_sum_is_sha_256_wherever_it_is_cut() {
    let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
    for len in [0, 1, 55, 56, 63, 64, 65, 119, 120, 128, 1000] {
        for step in [1, 7, 64, 100, 1000] {
            let mut sum = Sum::default();
            for part in data[..len].chunks(step) {
                sum.update(part);
                sum = serde_json::from_slice(&serde_json::to_vec(&sum).unwrap()).unwrap();
            }
            assert_eq!(sum.hex(), format!("{:x}", Sha256::digest(&data[..len])), "{len} by {step}");
        }
    }
}

/// Backup after backup with the same notes, as the app does it: each one restores to what the database held.
#[test]
fn a_backup_that_reads_only_what_changed_is_as_complete() {
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 5, 2000);
    let (d, notes) = (t.path().join("backup"), t.path().join("items.json"));
    fs::create_dir_all(&d).unwrap();
    let mut scan = LogScan::default();
    let mut n = 0;
    let mut backup = |read: &[i64]| {
        let mut items = Items::load(&notes);
        items.check(&d);
        let due: Vec<i64> = items.changed(&s.conn()).unwrap().into_iter().map(|b| b.0).collect();
        assert_eq!(due, read);
        let mut kept = HashSet::new();
        write(&s, &mut scan, &mut items, "desk", &d, &mut kept).unwrap();
        items.save(&notes).unwrap();
        super::super::prune(&d, &d, &kept).unwrap();
        assert_eq!(copies(t.path(), &d, &mut n), dump(&s.conn()));
    };
    let sql = |q: &str| { s.conn().execute_batch(q).unwrap(); };
    backup(&[0, 1, 2, 3, 4, 5]);
    backup(&[]);
    sql("INSERT INTO thread_items(id,thread_id,kind,text,created_at) VALUES('new','t1','user','one more',5)");
    s.add_events("thread", "t2", &["{\"type\":\"turn.completed\"}".into()]).unwrap();
    backup(&[5]);
    sql("UPDATE thread_items SET text='edited' WHERE id='i2500'; DELETE FROM thread_items WHERE id='i6500'");
    backup(&[1, 3]);
    // A worker goes, with a whole block of its own.
    sql("DELETE FROM events WHERE owner_id='t2'; DELETE FROM threads WHERE id='t2'; DELETE FROM thread_items WHERE rowid>=4000 AND rowid<6000");
    backup(&[1, 2]);
    // Files that aren't as they were written, as after a power cut.
    fs::write(d.join("db/items/0000003.000"), "").unwrap();
    fs::remove_file(d.join("db/items/0000000.000")).unwrap();
    backup(&[0, 3]);
    // Unreadable notes, and none.
    fs::write(&notes, "{\"1\":").unwrap();
    backup(&[0, 1, 2, 3, 4, 5]);
    fs::remove_file(&notes).unwrap();
    backup(&[0, 1, 2, 3, 4, 5]);
    // A change that no stamp tells of: the number of entries gives it away.
    sql("DROP TRIGGER item_blocks_delete; DELETE FROM thread_items WHERE id='i3000'");
    backup(&[]);
}

thread_local! {
    /// Done once by the next backup of this thread, when it has read ahead and is about to hold the database.
    pub(super) static BEFORE_THE_HOLD: std::cell::RefCell<Option<fn(&Store)>> = const { std::cell::RefCell::new(None) };
}

/// A block that was read ahead and then lost its rows, or some of its parts, leaves no file behind: a
/// restore reads every file there is.
#[test]
fn a_block_that_shrinks_during_the_backup_leaves_no_file() {
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 2, 2500);
    s.conn().execute("INSERT INTO thread_items(rowid,id,thread_id,kind,text,created_at) VALUES(9000,'huge','t1','tool',?1,5)", ["x".repeat(PART + 10)]).unwrap();
    let d = t.path().join("backup");
    fs::create_dir_all(&d).unwrap();
    let mut items = Items::default();
    BEFORE_THE_HOLD.set(Some(|s| s.conn().execute_batch(
        "DELETE FROM thread_items WHERE rowid>=2000 AND rowid<4000; UPDATE thread_items SET text='small' WHERE id='huge'").unwrap()));
    let mut n = 0;
    for _ in 0..2 {
        let mut kept = HashSet::new();
        let done = write(&s, &mut LogScan::default(), &mut items, "desk", &d, &mut kept).unwrap();
        assert!(!kept.contains(Path::new("db/items/0000001.000")) && !kept.contains(Path::new("db/items/0000004.001")), "{kept:?}");
        super::super::prune(&d, &d, &kept).unwrap();
        assert_eq!(done.bytes, kept.iter().map(|f| fs::metadata(d.join(f)).unwrap().len()).sum::<u64>());
        assert_eq!(copies(t.path(), &d, &mut n), dump(&s.conn()));
    }
}

/// Council goes on while a backup is made, and what the backup shows is still one moment.
#[test]
fn a_backup_made_during_work_shows_one_moment() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 5, 2000);
    let d = t.path().join("backup");
    fs::create_dir_all(&d).unwrap();
    s.conn().execute_batch("INSERT INTO meta(key,value) VALUES('tick','0')").unwrap();
    let done = AtomicBool::new(false);
    let (mut items, mut scan) = (Items::default(), LogScan::default());
    /// Also ends the writer when the test fails, or the test would wait for it forever.
    struct End<'a>(&'a AtomicBool);
    impl Drop for End<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    std::thread::scope(|scope| {
        let _end = End(&done);
        scope.spawn(|| {
            let mut i = 0;
            while !done.load(Ordering::Relaxed) {
                i += 1;
                // One step changes an old entry, a new one, a raw line and another table together.
                let c = s.conn();
                c.execute_batch(&format!(
                    "BEGIN; UPDATE meta SET value='{i}' WHERE key='tick'; UPDATE thread_items SET text='tick {i}' WHERE id='i{}';
                     UPDATE thread_items SET text='tick {i}' WHERE id='i9000';
                     INSERT INTO thread_items(id,thread_id,kind,text,created_at) VALUES('w{i}','t1','user','tick {i}',5);
                     INSERT INTO events(owner_kind,owner_id,seq,ts,raw) VALUES('thread','t3',{i}+10,1,'{{\"tick\":{i}}}'); COMMIT;", 10 + i % 5000)).unwrap();
                drop(c);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        for n in 0..8 {
            let mut kept = HashSet::new();
            write(&s, &mut scan, &mut items, "desk", &d, &mut kept).unwrap();
            let to = t.path().join(format!("restored{n}"));
            copy_dir(&d, &to);
            assemble(&to).unwrap();
            let c = Connection::open(to.join("council.db")).unwrap();
            let one = |sql: &str| c.query_row(&format!("SELECT CAST(({sql}) AS TEXT)"), [], |r| r.get::<_, String>(0)).unwrap();
            let tick = one("SELECT value FROM meta WHERE key='tick'");
            assert_ne!(tick, "0");
            assert_eq!(one("SELECT count(*) FROM thread_items WHERE id LIKE 'w%'"), tick);
            assert_eq!(one("SELECT text FROM thread_items WHERE id='i9000'"), format!("tick {tick}"));
            assert_eq!(one("SELECT json_extract(raw,'$.tick') FROM events WHERE owner_id='t3' ORDER BY seq DESC LIMIT 1"), tick);
        }
    });
}
