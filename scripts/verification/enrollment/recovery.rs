// Both real startup gates with no app, settings parser or store startup.
fn startup_allowed(data: &Path, after_restore: bool) -> bool {
    use crate::restore as backup;
    struct Paths<'a> {
        data: &'a Path,
    }
    let paths = Paths { data };
    let mut reached = false;
    (|| {
        if after_restore {
            // PIN: before_store
        } else {
            // PIN: before_settings
        }
        reached = true;
    })();
    reached
}

fn prepared() -> Result<tempfile::TempDir> {
    let dir = setup()?;
    let root = dir.path();
    fs::write(root.join("state.json"), "old")?;
    for (base, generation) in [("", "old"), ("restore-pending/data", "new")] {
        let files = root.join(base).join("projects/p/files");
        fs::create_dir_all(&files)?;
        fs::write(files.join("item"), generation)?;
    }
    commit(&open(&root.join("council.db"))?)?;
    Ok(dir)
}

fn blocked(root: &Path) -> Result<()> {
    let marker = root.join("restore-incomplete");
    let manifest = fs::read_to_string(&marker)?;
    for key in ["Data stage = ", "Settings stage = "] {
        let path = manifest
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .unwrap();
        assert!(root.join(path).is_dir());
    }
    for after in [false, true] {
        assert!(!startup_allowed(root, after));
    }
    assert!(install(root)
        .unwrap_err()
        .to_string()
        .contains("Manual recovery"));
    assert_eq!(fs::read_to_string(marker)?, manifest);
    let previous = root.join("before-sync");
    assert!(latest(&previous.join("council.db"))?);
    for item in ["settings.toml", "state.json"] {
        assert_eq!(fs::read_to_string(previous.join(item))?, "old");
    }
    Ok(())
}

#[test]
fn interrupted_moves_block_before_settings_and_store() -> Result<()> {
    for point in [
        "previous",
        "files",
        "incoming-media",
        "settings.toml",
        "incoming.toml",
        "incoming.db",
        "incoming-state.json",
    ] {
        let dir = prepared()?;
        let root = dir.path();
        assert_eq!(child(root, point)?, 73, "{point}");
        blocked(root)?;
        if point == "previous" {
            assert!(root.join("restore-pending/council.db").exists());
        } else {
            assert_eq!(
                fs::read_to_string(root.join("before-sync/artifacts/item"))?,
                "old"
            );
        }
        if point == "incoming.toml" {
            // cdaa061f could open this old DB alongside the new files.
            assert!(latest(&root.join("council.db"))?);
            for item in ["settings.toml", "artifacts/item", "projects/p/files/item"] {
                assert_eq!(fs::read_to_string(root.join(item))?, "new");
            }
        }
    }
    Ok(())
}

#[test]
fn failed_state_publish_keeps_recovery_paths() -> Result<()> {
    let dir = prepared()?;
    let root = dir.path();
    assert_eq!(child(root, "fail-state")?, 0);
    blocked(root)?;
    assert_eq!(fs::read_to_string(root.join("state.json"))?, "old");
    assert_safe(&open(&root.join("council.db"))?)
}

#[test]
fn marker_retires_only_after_consistent_publication_or_rollback() -> Result<()> {
    for rollback in [false, true] {
        let dir = prepared()?;
        let root = dir.path();
        if rollback {
            fs::write(root.join("restore-pending/data/projects/invalid"), "bad")?;
            assert!(install(root)
                .unwrap_err()
                .to_string()
                .contains("Invalid project folder"));
            assert!(latest(&root.join("council.db"))?);
        } else {
            assert_eq!(child(root, "restore-incomplete")?, 73);
            assert_safe(&open(&root.join("council.db"))?)?;
        }
        for item in [
            "settings.toml",
            "state.json",
            "artifacts/item",
            "projects/p/files/item",
        ] {
            assert_eq!(
                fs::read_to_string(root.join(item))?,
                if rollback { "old" } else { "new" }
            );
        }
        assert!(startup_allowed(root, false) && startup_allowed(root, true));
    }
    Ok(())
}
