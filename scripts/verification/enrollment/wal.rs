use super::*;
use std::{io, process::Command};

fn install(root: &Path) -> Result<()> {
    restore::install(
        root,
        &root.join("restore-pending"),
        &root.join("before-sync"),
        &root.join("settings.toml"),
        true,
        (&root.join("state.json"), b"new"),
        |file| {
            fs::write(file, "new")?;
            Ok(())
        },
    )
}

fn setup() -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir_in(".")?;
    let root = dir.path();
    fs::create_dir_all(root.join("restore-pending/data/artifacts"))?;
    fs::create_dir(root.join("artifacts"))?;
    fs::write(root.join("settings.toml"), "old")?;
    fs::write(root.join("artifacts/item"), "old")?;
    fs::write(root.join("restore-pending/data/artifacts/item"), "new")?;
    snapshot(&root.join("council.db"), 22)?;
    snapshot(&root.join("restore-pending/council.db"), 23)?;
    Ok(dir)
}

fn commit(db: &Connection) -> Result<()> {
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
        BEGIN IMMEDIATE;
        UPDATE projects SET name='latest' WHERE id='p';
        UPDATE auto_merge_draft SET attempted=1 WHERE worker='pending';
        COMMIT;",
    )?;
    Ok(())
}

fn latest(path: &Path) -> Result<bool> {
    let db = open(path)?;
    Ok(
        db.query_row("SELECT name='latest' FROM projects WHERE id='p'", [], |r| {
            r.get::<_, bool>(0)
        })? && tickets::pending(&db)?.is_empty()
            && tickets::candidate(&db, "pending", "pending-url")?
                .unwrap()
                .2
            && tickets::candidate(&db, "spent", "spent-url")?.unwrap().2,
    )
}

// The harness redirects just the installer's rename calls here.
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    let stop = std::env::var("EXIT_AFTER").ok();
    if stop.as_deref() == Some("fail-state") && from.as_ref().ends_with("incoming-state.json") {
        return Err(io::Error::other("interrupted state publication"));
    }
    fs::rename(&from, &to)?;
    let point = if from.as_ref().ends_with("data/artifacts") {
        Some("incoming-media")
    } else {
        from.as_ref().file_name().and_then(|s| s.to_str())
    };
    if stop.as_deref() == point {
        std::process::exit(73);
    }
    Ok(())
}

fn child(root: &Path, point: &str) -> Result<i32> {
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", "wal::worker", "--ignored"])
        .current_dir(root)
        .env("EXIT_AFTER", point)
        .output()?;
    ensure!(
        output.status.success() || matches!(output.status.code(), Some(73 | 74)),
        "child error {:?} {:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.status.code().unwrap())
}

#[test]
#[ignore]
fn worker() -> Result<()> {
    if std::env::var("EXIT_AFTER")? == "commit" {
        let db = open(Path::new("council.db"))?;
        commit(&db)?;
        std::process::exit(73);
    }
    if std::env::var("EXIT_AFTER")? == "fail-state" {
        let err = install(Path::new(".")).unwrap_err();
        ensure!(err.to_string().contains("interrupted state publication"));
        return Ok(());
    }
    match install(Path::new(".")) {
        Err(e) if e.to_string().starts_with("Restore refused:") => std::process::exit(74),
        result => result,
    }
}

#[test]
fn uncheckpointed_commit_refused_then_recovered() -> Result<()> {
    let dir = setup()?;
    let root = dir.path();
    let path = root.join("council.db");
    assert_eq!(child(root, "commit")?, 73);
    let wal = root.join("council.db-wal");
    let bytes = fs::read(&wal)?;
    assert!(bytes.len() > 32);
    // The main file alone really would resurrect a pending ticket.
    let stale = root.join("main-only.db");
    fs::copy(&path, &stale)?;
    assert_eq!(tickets::pending(&open(&stale)?)?, ["pending"]);
    assert_eq!(child(root, "install")?, 74);
    assert_eq!(fs::read(wal)?, bytes);
    assert!(!root.join("before-sync").exists());
    assert!(latest(&path)?); // SQLite replays and closes its WAL.
    assert_eq!(child(root, "install")?, 0);
    assert!(latest(&root.join("before-sync/council.db"))?);
    verify_restored(&path)
}

#[test]
fn live_reader_and_writer_block_install() -> Result<()> {
    for wal in [false, true] {
        for sql in ["BEGIN; SELECT name FROM projects", "BEGIN IMMEDIATE"] {
            let dir = setup()?;
            let root = dir.path();
            let path = root.join("council.db");
            let db = open(&path)?;
            if wal {
                commit(&db)?;
            }
            db.execute_batch(sql)?;
            if !wal {
                assert!(!root.join("council.db-wal").exists());
            }
            assert_eq!(child(root, "install")?, 74);
            assert!(!root.join("before-sync").exists());
            assert!(root.join("restore-pending/council.db").exists());
            db.execute_batch("COMMIT")?;
            drop(db);
            if wal {
                assert!(latest(&path)?);
            }
            assert_eq!(child(root, "install")?, 0);
            verify_restored(&path)?;
        }
    }
    Ok(())
}

#[test]
fn orphan_sidecars_never_move() -> Result<()> {
    for pending in [true, false] {
        let dir = setup()?;
        let root = dir.path();
        let base = if pending {
            root.join("restore-pending")
        } else {
            root.to_owned()
        };
        let db = base.join("council.db");
        let original = fs::read(&db)?;
        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar = base.join(format!("council.db{suffix}"));
            fs::write(&sidecar, b"invalid")?;
            assert!(install(root).unwrap_err().to_string().contains(suffix));
            assert_eq!(fs::read(&sidecar)?, b"invalid");
            assert_eq!(fs::read(&db)?, original);
            fs::remove_file(sidecar)?;
        }
        assert!(!root.join("before-sync").exists());
    }
    Ok(())
}

#[test]
fn exit_at_install_boundaries() -> Result<()> {
    for point in [
        "before-sync",
        "previous",
        "restore-pending",
        "artifacts",
        "incoming-media",
        "settings.toml",
        "incoming.toml",
        "incoming.db",
    ] {
        let dir = setup()?;
        let root = dir.path();
        let path = root.join("council.db");
        fs::create_dir(root.join("before-sync"))?;
        commit(&open(&path)?)?;
        assert!(!root.join("council.db-wal").exists());
        assert_eq!(child(root, point)?, 73, "{point}");
        let keep = root.join("before-sync/council.db");
        if point == "before-sync" {
            assert!(latest(&path)?);
            assert!(root.join("restore-pending").exists());
            continue;
        }
        assert!(latest(&keep)?);
        if point == "incoming.db" {
            verify_restored(&path)?;
        } else {
            assert!(latest(&path)?, "{point}");
            open(&path)?.execute_batch("UPDATE projects SET name='after restart'")?;
            assert!(latest(&keep)?, "prior DB changed after restart at {point}");
        }
        assert_eq!(root.join("restore-pending").exists(), point == "previous");
    }
    Ok(())
}

#[test]
fn export_sees_committed_wal_only() -> Result<()> {
    let dir = setup()?;
    let root = dir.path();
    let path = root.join("council.db");
    let writer = open(&path)?;
    commit(&writer)?;
    writer.execute_batch("BEGIN IMMEDIATE; UPDATE projects SET name='uncommitted'")?;
    let exporter = standalone::Export {
        conn: Mutex::new(open(&path)?),
    };
    let output = root.join("export.db");
    exporter.snapshot_to(&output)?;
    let snapshot = open(&output)?;
    assert_safe(&snapshot)?;
    assert_eq!(
        snapshot.query_row("SELECT name FROM projects WHERE id='p'", [], |row| row
            .get::<_, String>(
            0
        ))?,
        "latest"
    );
    drop(snapshot);
    writer.execute_batch("ROLLBACK")?;
    assert!(latest(&path)?);
    verify_restored(&output)
}
