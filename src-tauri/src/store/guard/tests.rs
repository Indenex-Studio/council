use super::*;
use crate::backends::BackendKind;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

const DB: &str = "COUNCIL_TEST_LOCKED_DB";

/// Not a test of its own: the other process in the tests below, which holds the database until killed.
#[test]
fn holder() {
    let Some(db) = std::env::var_os(DB) else { return };
    let s = Store::open_locked(Path::new(&db), Duration::ZERO).unwrap();
    s.add_account(BackendKind::Claude, "From the other process", None).unwrap();
    println!("\nHOLDING");
    std::thread::sleep(Duration::from_secs(120));
}

fn holder_command(db: &Path) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", "store::guard::tests::holder", "--nocapture"]).env(DB, db);
    c
}

fn hold(db: &Path) -> Child {
    let mut c = holder_command(db).stdout(Stdio::piped()).spawn().unwrap();
    let out = BufReader::new(c.stdout.take().unwrap());
    assert!(out.lines().map_while(|l| l.ok()).any(|l| l == "HOLDING"), "the other process never opened it");
    c
}

fn busy(r: rusqlite::Result<i64>) -> bool {
    r.is_err_and(|e| e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy))
}

#[test]
fn keeps_others_out_without_a_shared_helper_file() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    let s = Store::open_locked(&db, Duration::ZERO).unwrap();
    assert!(!t.path().join("council.db-shm").exists());
    for flags in [rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE] {
        let other = Connection::open_with_flags(&db, flags).unwrap();
        other.busy_timeout(Duration::ZERO).unwrap();
        assert!(busy(other.query_row("SELECT count(*) FROM accounts", [], |r| r.get(0))));
    }
    // Council itself, and its backups, work as before.
    s.add_account(BackendKind::Claude, "Claude", None).unwrap();
    s.snapshot_to(&t.path().join("backup.db")).unwrap();
    assert_eq!(s.log_state(), Some(LogState::Ours));
}

#[test]
fn a_second_council_is_told_it_is_in_use() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    let mut other = hold(&db);
    assert!(wait_until_free(&db, Duration::from_millis(200)).unwrap_err().is::<InUse>());
    assert!(Store::open_locked(&db, Duration::from_millis(200)).err().unwrap().is::<InUse>());
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn a_reader_already_there_is_reported_too() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    let other = Store::open(&db).unwrap();
    assert!(Store::open_locked(&db, Duration::ZERO).err().unwrap().is::<InUse>());
    drop(other);
    Store::open_locked(&db, Duration::ZERO).unwrap();
}

#[test]
fn opens_at_once_after_a_crash_with_everything_saved() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    let mut other = hold(&db);
    other.kill().unwrap(); // SIGKILL: no clean-up of any kind
    other.wait().unwrap();
    assert!(std::fs::metadata(log_path(&db)).unwrap().len() > 0, "the newest changes are only in the log");
    // What an earlier Council that crashed leaves behind.
    std::fs::write(t.path().join("council.db-shm"), [0u8; 32768]).unwrap();
    wait_until_free(&db, Duration::ZERO).unwrap();
    let s = Store::open_locked(&db, Duration::ZERO).unwrap();
    assert_eq!(s.accounts().unwrap()[0].name, "From the other process");
}

#[test]
fn waits_for_a_council_that_is_still_closing() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    let mut other = hold(&db);
    let closing = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        other.kill().unwrap();
        other.wait().unwrap();
    });
    Store::open_locked(&db, Duration::from_secs(30)).unwrap();
    closing.join().unwrap();
}

#[test]
fn checking_the_locks_leaves_any_file_alone() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    wait_until_free(&db, Duration::ZERO).unwrap();
    assert!(!db.exists());
    std::fs::write(&db, b"not a database").unwrap();
    wait_until_free(&db, Duration::ZERO).unwrap();
    assert_eq!(std::fs::read(&db).unwrap(), b"not a database");
    let e = Store::open_locked(&db, Duration::ZERO).err().unwrap();
    assert!(!e.is::<InUse>(), "damage isn't reported as another program");
}

/// A program with invisible locks deletes the log when it closes. What Council writes next must
/// survive even a crash, once saved.
#[test]
fn changes_after_the_log_is_deleted_reach_the_database_file() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    let s = Store::open_locked(&db, Duration::ZERO).unwrap();
    std::fs::remove_file(log_path(&db)).unwrap();
    assert_eq!(s.log_state(), Some(LogState::Missing));
    let on_disk = |to: &str| {
        let to = t.path().join(to);
        std::fs::copy(&db, &to).unwrap();
        Store::open(&to).unwrap().accounts().unwrap().len()
    };
    for (i, name) in ["One", "Two"].iter().enumerate() {
        s.add_account(BackendKind::Claude, name, Some(Path::new(&format!("/h/{i}")))).unwrap();
        assert_eq!(on_disk(&format!("before-{i}")), i, "only in the deleted log");
        s.save_missing_log().unwrap();
        assert_eq!(on_disk(&format!("after-{i}")), i + 1);
    }
}

#[test]
fn a_replaced_log_is_noticed_and_everything_is_in_the_copy() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    let s = Store::open_locked(&db, Duration::ZERO).unwrap();
    std::fs::remove_file(log_path(&db)).unwrap();
    std::fs::write(log_path(&db), b"").unwrap();
    s.add_account(BackendKind::Claude, "Newest", None).unwrap();
    assert_eq!(s.log_state(), Some(LogState::Replaced));
    let before = std::fs::read(&db).unwrap();
    s.save_missing_log().unwrap();
    assert_eq!(std::fs::read(&db).unwrap(), before, "another program's log may belong to it now");
    let copy = s.rescue_to(&t.path().join("rescue")).unwrap();
    assert_eq!(Store::open(&copy).unwrap().accounts().unwrap()[0].name, "Newest");
    assert_eq!(std::fs::metadata(t.path().join("rescue")).unwrap().mode() & 0o777, 0o700);
}

#[test]
fn a_removed_or_replaced_database_is_noticed_and_still_saved() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("council.db");
    let s = Store::open_locked(&db, Duration::ZERO).unwrap();
    s.add_account(BackendKind::Claude, "Newest", None).unwrap();
    std::fs::remove_file(&db).unwrap();
    assert_eq!(s.log_state(), Some(LogState::Replaced));
    let copy = s.rescue_to(&t.path().join("rescue")).unwrap();
    assert_eq!(Store::open(&copy).unwrap().accounts().unwrap()[0].name, "Newest");
    std::fs::write(&db, b"").unwrap();
    assert_eq!(s.log_state(), Some(LogState::Replaced));
}

#[test]
fn a_linked_database_is_locked_and_watched_like_any_other() {
    let t = tempfile::tempdir().unwrap();
    let real = t.path().join("elsewhere");
    std::fs::create_dir(&real).unwrap();
    let db = t.path().join("council.db");
    drop(Store::open(&real.join("council.db")).unwrap());
    std::os::unix::fs::symlink(real.join("council.db"), &db).unwrap();
    let s = Store::open_locked(&db, Duration::ZERO).unwrap();
    assert_eq!(s.log_state(), Some(LogState::Ours));
    std::fs::remove_file(real.join("council.db-wal")).unwrap();
    assert_eq!(s.log_state(), Some(LogState::Missing));
}

/// Opening and closing the database as an ordinary file would silently drop the lock.
#[test]
fn sharing_the_database_is_refused_and_keeps_the_lock() {
    let t = tempfile::tempdir().unwrap();
    let mut p = crate::paths::Paths::under(t.path());
    p.home = t.path().to_path_buf();
    p.ensure().unwrap();
    let store = Store::open_locked(&p.db(), Duration::ZERO).unwrap();
    let st = crate::state::AppState::new(p.clone(), store, Default::default());
    let e = crate::visuals::share(&st, "p", None, &p.db(), "concept", "", "C", "claude").unwrap_err();
    assert!(e.to_string().contains("own database"), "{e}");
    // Locks within one process don't conflict, so another one has to try.
    let out = holder_command(&p.db()).output().unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains(&InUse.to_string()), "{out:?}");
}
