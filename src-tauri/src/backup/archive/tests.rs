use super::*;
use crate::store::Store;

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
fn dump(c: &Connection) -> BTreeMap<String, Vec<String>> {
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
    let (contents, _) = write(&s.conn(), &mut LogScan::default(), "desk", d, &mut kept).unwrap();
    (kept, contents)
}

fn copy_dir(from: &Path, to: &Path) {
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
    let (_, bytes) = write(&s.conn(), &mut LogScan::default(), "desk", &d, &mut kept).unwrap();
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
