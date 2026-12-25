use super::*;
use crate::backends::BackendKind;
use std::process::Command;

fn acct(s: &Store, n: &str) { s.add_account(BackendKind::Claude, n, Some(Path::new(&format!("/h/{n}")))).unwrap(); }

/// council.db is a link to another disk. Opens on main.
#[test]
fn probe_symlinked_database() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir(t.path().join("big")).unwrap();
    let (real, link) = (t.path().join("big/council.db"), t.path().join("council.db"));
    acct(&Store::open(&real).unwrap(), "a");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(Store::open(&link).unwrap().accounts().unwrap().len(), 1, "shared open works");
    Store::open_locked(&link, Duration::ZERO).unwrap();
}

/// A backup is a VACUUM INTO copy (not WAL). It has to open locked, without a helper file.
#[test]
fn probe_restored_copy_opens_locked() {
    let t = tempfile::tempdir().unwrap();
    let (a, b) = (t.path().join("a.db"), t.path().join("council.db"));
    let s = Store::open_locked(&a, Duration::ZERO).unwrap();
    acct(&s, "a");
    s.snapshot_to(&b).unwrap();
    let r = Store::open_locked(&b, Duration::ZERO).unwrap();
    assert_eq!(r.accounts().unwrap().len(), 1);
    assert!(!t.path().join("council.db-shm").exists());
    assert_eq!(r.log_state(), Some(LogState::Ours));
}

/// Any open+close of council.db inside the process drops the lock.
#[test]
fn probe_in_process_read_drops_the_lock() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    let s = Store::open_locked(&db, Duration::ZERO).unwrap();
    acct(&s, "a");
    let other = |sql: &str| {
        let o = Command::new("python3").args(["-c", "import sqlite3,sys\ntry:\n c=sqlite3.connect(sys.argv[1],timeout=0); c.execute(sys.argv[2]); c.commit(); c.close(); print('IN')\nexcept Exception as e: print('REFUSED',e)"]).arg(&db).arg(sql).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    println!("before: {}", other("select count(*) from accounts"));
    drop(std::fs::File::open(&db).unwrap());
    println!("after an in-process read: {}", other("select count(*) from accounts"));
    println!("state {:?}", s.log_state());
}

/// Rescue when the disk fills up. PROBE_SMALL is a small tmpfs.
#[test]
fn probe_full_disk() {
    let Some(d) = std::env::var_os("PROBE_SMALL") else { return };
    let d = Path::new(&d);
    let db = d.join("council.db");
    let s = Store::open_locked(&db, Duration::ZERO).unwrap();
    s.conn().execute_batch("CREATE TABLE fat(b); WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<3000) INSERT INTO fat SELECT randomblob(4000) FROM n;").unwrap();
    std::fs::remove_file(log_path(&db)).unwrap();
    println!("free {} result {:?}", free_space(d).unwrap(), s.rescue_to(&d.join("rescue")));
    // Pass the free check, then run out halfway.
    let f = |mb: usize| std::fs::write(d.join("fill"), vec![1u8; mb << 20]).is_ok();
    s.save_missing_log().unwrap();
    f((free_space(d).unwrap() >> 20) as usize - 6);
    println!("free {} snapshot {:?}", free_space(d).unwrap(), s.snapshot_to(&d.join("rescue/x.partial")));
    acct(&s, "after"); 
    println!("write after full: accounts {} state {:?} save {:?}", s.accounts().unwrap().len(), s.log_state(), s.save_missing_log());
    let _ = std::fs::remove_file(d.join("rescue/x.partial"));
    println!("save once there is room {:?}", s.save_missing_log());
    let copy = d.join("rescue/copy.db"); std::fs::remove_file(d.join("fill")).unwrap();
    std::fs::copy(&db, &copy).unwrap();
    println!("on disk accounts {}", Store::open(&copy).unwrap().accounts().unwrap().len());
}

/// How long the store is held for a big database.
#[test]
fn probe_big() {
    let Some(d) = std::env::var_os("PROBE_BIG") else { return };
    let d = Path::new(&d); let db = d.join("council.db");
    let s = std::sync::Arc::new(Store::open_locked(&db, Duration::ZERO).unwrap());
    s.conn().execute_batch("CREATE TABLE fat(b);").unwrap();
    for _ in 0..20 { s.conn().execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<25000) INSERT INTO fat SELECT randomblob(4000) FROM n;").unwrap(); }
    std::fs::remove_file(log_path(&db)).unwrap();
    let t = Instant::now(); s.save_missing_log().unwrap(); println!("save {:?}", t.elapsed());
    let s2 = s.clone();
    let h = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(200)); let t = Instant::now(); s2.accounts().unwrap(); t.elapsed() });
    let t = Instant::now(); let p = s.rescue_to(&d.join("rescue")).unwrap();
    println!("db {} MB, rescue {:?}, another call waited {:?}", std::fs::metadata(p).unwrap().len() >> 20, t.elapsed(), h.join().unwrap());
}
