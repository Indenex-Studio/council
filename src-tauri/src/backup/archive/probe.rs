
use super::tests::{copy_dir, dump, filled};
use super::*;

struct Rng(u64);

thread_local!(static MEANWHILE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) });
fn meanwhile(s: &Store) {
    MEANWHILE.with_borrow(|q| s.conn().execute_batch(q).unwrap_or_else(|e| panic!("{q}: {e}")));
}

impl Rng {
    fn n(&mut self, max: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % max
    }
}

fn prune(d: &Path, kept: &HashSet<PathBuf>) {
    for sub in ["db/items", "db/core"] {
        for f in sorted(&d.join(sub)).unwrap() {
            if !kept.contains(f.strip_prefix(d).unwrap()) {
                fs::remove_file(f).unwrap();
            }
        }
    }
}

/// Random work, failures, damage, older versions and older databases between backups: each finished backup
/// restores, in this version and in 0.12.0, to exactly what the database held.
#[test]
fn random_histories_restore() {
    for seed in 1..=12u64 {
        let mut r = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15));
        let t = tempfile::tempdir().unwrap();
        let live = t.path().join("live.db");
        let mut s = filled(&live, 5, 1500);
        let (d, notes, scanf) = (t.path().join("backup"), t.path().join("items.json"), t.path().join("scan.json"));
        fs::create_dir_all(&d).unwrap();
        let snap = t.path().join("snap.db");
        let mut fresh = 0;
        let (mut reread, mut backups, mut replaced) = (0, 0, 0);
        for round in 0..35 {
            for _ in 0..r.n(5) {
                let id = format!("i{}", 1 + r.n(7500));
                fresh += 1;
                let sql = match r.n(11) {
                    0 | 1 => format!("INSERT INTO thread_items(id,thread_id,kind,text,created_at) VALUES('n{fresh}','t1','user','né \u{1F600}',5)"),
                    2 | 3 => format!("UPDATE thread_items SET text='edit {fresh}' WHERE id='{id}'"),
                    4 => format!("DELETE FROM thread_items WHERE id='{id}'"),
                    5 => { let a = r.n(9000); format!("DELETE FROM thread_items WHERE rowid>={a} AND rowid<{a}+2500 AND rowid%3=0") }
                    6 => format!("UPDATE OR REPLACE thread_items SET rowid={} WHERE id='{id}'", r.n(14000) + 1),
                    // The old row goes from another block, and no delete trigger tells of it.
                    7 => { replaced += 1; format!("INSERT OR REPLACE INTO thread_items(id,thread_id,kind,text,created_at) VALUES('{id}','t1','user','replaced {fresh}',5)") }
                    8 => format!("DELETE FROM threads WHERE id='t{}' AND {}", 2 + r.n(4), (r.n(5) == 0) as i32),
                    9 => format!("BEGIN; UPDATE thread_items SET text='never {fresh}'; ROLLBACK; BEGIN; SAVEPOINT a; DELETE FROM thread_items WHERE id='{id}'; ROLLBACK TO a; COMMIT"),
                    _ => "VACUUM".into(),
                };
                s.conn().execute_batch(&sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
            }
            if s.conn().query_row("SELECT count(*) FROM thread_items", [], |r| r.get::<_, i64>(0)).unwrap() < 500 {
                s.conn().execute_batch(&format!("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<7000) INSERT INTO thread_items(id,thread_id,kind,text,created_at) SELECT 'f{round}-'||i,'t1','assistant','again '||i,i FROM n")).unwrap();
            }
            s.add_events("thread", "t1", &[format!("{{\"type\":\"turn.completed\",\"n\":{round}}}"), "not json".into()]).unwrap();
            match r.n(12) {
                0 => { let _ = fs::remove_file(&snap); s.snapshot_to(&snap).unwrap(); }
                1 if snap.exists() => {
                    // The database is an older copy of itself again.
                    drop(s);
                    for x in ["live.db", "live.db-wal", "live.db-shm"] { let _ = fs::remove_file(t.path().join(x)); }
                    fs::copy(&snap, &live).unwrap();
                    let _ = fs::remove_file(&scanf);
                    s = Store::open(&live).unwrap();
                }
                2 => { drop(s); s = Store::open(&live).unwrap(); }
                3 => if let Some(f) = sorted(&d.join("db/items")).unwrap().first() { let b = fs::read(f).unwrap(); fs::write(f, b.iter().rev().copied().collect::<Vec<_>>()).unwrap(); },
                4 => { let _ = fs::write(&notes, "\0\0\0"); }
                5 => if let Some(f) = sorted(&d.join("db/items")).unwrap().last() { fs::remove_file(f).unwrap(); },
                _ => {}
            }
            let mut kept = HashSet::new();
            let mut scan = LogScan::load(&scanf);
            match r.n(8) {
                // 0.12.0 backs up in between, and knows nothing of the notes.
                0 => {
                    old::write(&s.conn(), &mut old::LogScan::default(), "desk", &d, &mut kept).unwrap();
                    prune(&d, &kept);
                    continue;
                }
                // Fails after the first pass.
                1 => {
                    fs::create_dir(d.join("core.tmp")).unwrap();
                    assert!(write(&s, &mut scan, &mut Items::load(&notes), "desk", &d, &mut kept).is_err());
                    fs::remove_dir(d.join("core.tmp")).unwrap();
                    continue;
                }
                _ => {}
            }
            // Work goes on between reading ahead and the hold.
            let a = r.n(14000);
            MEANWHILE.set(match r.n(7) {
                0 => format!("DELETE FROM thread_items WHERE rowid>={a} AND rowid<{a}+4000"),
                1 => format!("DELETE FROM events WHERE owner_id='t{0}'; DELETE FROM threads WHERE id='t{0}'", 2 + r.n(4)),
                2 => format!("INSERT INTO thread_items(rowid,id,thread_id,kind,text,created_at) SELECT max(rowid)+2000,'m{round}','t1','user','far',5 FROM thread_items"),
                3 => format!("INSERT OR REPLACE INTO thread_items(id,thread_id,kind,text,created_at) VALUES('i{}','t1','user','replaced meanwhile',5)", 1 + a % 7500),
                4 => "DELETE FROM thread_items".into(),
                5 => "UPDATE thread_items SET rowid=rowid+20000 WHERE rowid%7=0 AND rowid<20000 AND NOT EXISTS(SELECT 1 FROM thread_items b WHERE b.rowid=thread_items.rowid+20000)".into(),
                _ => String::new(),
            });
            super::tests::BEFORE_THE_HOLD.set(Some(meanwhile));
            let mut items = Items::load(&notes);
            let done = write(&s, &mut scan, &mut items, "desk", &d, &mut kept).unwrap();
            items.save(&notes).unwrap();
            scan.save(&scanf);
            prune(&d, &kept);
            backups += 1;
            reread += (items.0.values().filter(|b| b.stamp == 0).count() > 0) as i32;
            let on_disk: u64 = kept.iter().map(|f| fs::metadata(d.join(f)).unwrap().len()).sum();
            assert_eq!(on_disk, done.bytes);
            let want = dump(&s.conn());
            let (a, b) = (t.path().join("a"), t.path().join("b"));
            for x in [&a, &b] { let _ = fs::remove_dir_all(x); copy_dir(&d, x); }
            assemble(&a).unwrap_or_else(|e| panic!("seed {seed} round {round}: {e:#}"));
            old::assemble(&b).unwrap_or_else(|e| panic!("0.12.0, seed {seed} round {round}: {e:#}"));
            for x in [&a, &b] {
                let got = dump(&Connection::open(x.join("council.db")).unwrap());
                for (k, v) in &want { assert!(got.get(k) == Some(v), "seed {seed} round {round}: {k}"); }
                assert_eq!(got.len(), want.len());
            }
        }
        eprintln!("seed {seed}: {backups} backups, {replaced} silent replaces, {reread} with odd stamps");
    }
}

/// How much memory the raw lines take that are now held until the end of a backup.
#[test]
fn raw_lines_in_memory() {
    let rss = || fs::read_to_string("/proc/self/status").unwrap().lines().find_map(|l| l.strip_prefix("VmHWM:").map(|v| v.trim().to_string())).unwrap();
    let t = tempfile::tempdir().unwrap();
    let s = filled(&t.path().join("live.db"), 2, 10);
    s.conn().execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<100000) INSERT INTO events(owner_kind,owner_id,seq,ts,raw) SELECT 'thread','t1',i+100,1,'plain '||hex(randomblob(1000)) FROM n").unwrap();
    eprintln!("before {}", rss());
    let d = t.path().join("old"); fs::create_dir_all(&d).unwrap();
    old::write(&s.conn(), &mut old::LogScan::default(), "desk", &d, &mut HashSet::new()).unwrap();
    eprintln!("0.12.0: {}", rss());
    let d = t.path().join("new"); fs::create_dir_all(&d).unwrap();
    write(&s, &mut LogScan::default(), &mut Items::default(), "desk", &d, &mut HashSet::new()).unwrap();
    eprintln!("0.12.3: {}", rss());
}
