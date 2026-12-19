//! Only the creating worker may retire a checkout. No startup sweeper or
//! Drop cleanup: an interrupted Git or Codex child can outlive its parent.
use anyhow::{bail, Result};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

const LIMIT: usize = 32;

pub(super) fn allocate(parent: &Path) -> Result<PathBuf> {
    fs::create_dir_all(parent)?;
    for slot in 0..LIMIT {
        let dir = parent.join(format!("cloud-launcher-v2-{slot:02}"));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("All {LIMIT} cloud launcher slots in {} are occupied. Stop unused cloud workers or inspect retained checkouts for interrupted work.", parent.display())
}

#[derive(PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    directory: bool,
    link: Option<PathBuf>,
    size: u64,
    changed: (i64, i64),
}

fn stamp(path: &Path) -> io::Result<Stamp> {
    let m = fs::symlink_metadata(path)?;
    let git_lock = path.extension().is_some_and(|ext| ext == "lock")
        && path.components().any(|part| part.as_os_str() == ".git");
    // Both calls operate on the link itself, including dangling links. Only
    // real directories are traversed. Never classify a link as a directory.
    let link = m.is_symlink().then(|| fs::read_link(path)).transpose()?;
    if git_lock || (!m.is_dir() && ((!m.is_file() && link.is_none()) || m.nlink() != 1)) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Stamp {
        dev: m.dev(),
        ino: m.ino(),
        directory: m.is_dir(),
        link,
        size: m.len(),
        changed: (m.ctime(), m.ctime_nsec()),
    })
}

type Manifest = BTreeMap<PathBuf, Stamp>;

fn snapshot(root: &Path) -> io::Result<Manifest> {
    let mut entries = Manifest::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let entry = stamp(&path)?;
        if entry.directory {
            for child in fs::read_dir(&path)? {
                pending.push(child?.path());
            }
        }
        entries.insert(path, entry);
    }
    Ok(entries)
}

pub struct Launcher {
    dir: PathBuf,
    original: Option<Manifest>,
}

impl Launcher {
    pub(super) fn verified(dir: PathBuf, tracked_links: &HashSet<PathBuf>) -> Self {
        let original = snapshot(&dir).ok().filter(|entries| {
            entries.iter().all(|(path, entry)| {
                if entry.link.is_none() {
                    return true;
                }
                let Ok(relative) = path.strip_prefix(&dir) else { return false };
                !relative.as_os_str().is_empty() && !relative.starts_with(".git") && tracked_links.contains(relative)
            })
        });
        Self { original, dir }
    }

    #[cfg(test)]
    pub(super) fn unmanaged(dir: PathBuf) -> Self {
        Self { original: None, dir }
    }

    pub(super) fn path(&self) -> &Path {
        &self.dir
    }

    // Called only after wait succeeds. CommandPlan gives each CLI its own
    // process group. Signal zero probes existence without sending a signal.
    pub(super) fn reaped(&mut self, pid: Option<u32>) {
        let gone = pid.is_some_and(|id| {
            (unsafe { libc::killpg(id as i32, 0) == -1 })
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        });
        if !gone {
            self.original = None;
        }
    }

    pub(super) fn retire(self) -> io::Result<()> {
        let Some(mut original) = self.original else { return Ok(()) };
        if snapshot(&self.dir)? != original {
            return Ok(());
        }
        // Children first. Never recursively remove a directory or delete
        // entries discovered during cleanup. Directory ctimes change as we go.
        // Keep the recovery record until all checkout data is gone.
        let git = self.dir.join(".git");
        let last = [git.join("council-launcher.json"), git, self.dir];
        let mut tail = Vec::new();
        for path in last {
            if let Some(entry) = original.remove(&path) {
                tail.push((path, entry));
            }
        }
        for (path, before) in original.into_iter().rev().chain(tail) {
            let now = stamp(&path)?;
            if before.directory && now.directory && (now.dev, now.ino) == (before.dev, before.ino) {
                fs::remove_dir(path)?;
            } else if !before.directory && now == before {
                fs::remove_file(path)?;
            } else {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create(parent: &Path) -> Launcher {
        let dir = allocate(parent).unwrap();
        fs::create_dir(dir.join(".git")).unwrap();
        fs::write(dir.join(".git/HEAD"), "main").unwrap();
        Launcher::verified(dir, &HashSet::new())
    }

    #[test]
    fn clean_stops_recycle_only_their_own_slots() {
        let home = tempfile::tempdir().unwrap();
        let active = create(home.path());
        let abandoned = create(home.path()).dir;
        let unknown = home.path().join("cloud-launcher-v2-02");
        fs::write(&unknown, "owner data").unwrap();
        for _ in 0..LIMIT * 2 {
            let lease = create(home.path());
            let path = lease.dir.clone();
            lease.retire().unwrap();
            assert!(!path.exists());
        }
        assert!(active.dir.exists() && abandoned.exists());
        assert_eq!(fs::read_to_string(unknown).unwrap(), "owner data");
        for _ in 3..LIMIT {
            drop(create(home.path()));
        }
        assert!(allocate(home.path()).is_err());
    }

    #[test]
    fn reaped_group_allows_retirement_but_replaced_paths_do_not() {
        use std::os::unix::process::CommandExt;
        let home = tempfile::tempdir().unwrap();
        let mut lease = create(home.path());
        let path = lease.dir.clone();
        let mut child = std::process::Command::new("true").process_group(0).spawn().unwrap();
        child.wait().unwrap();
        lease.reaped(Some(child.id()));
        lease.retire().unwrap();
        assert!(!path.exists());

        let lease = create(home.path());
        let moved = home.path().join("moved");
        fs::rename(&lease.dir, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &lease.dir).unwrap();
        let _ = lease.retire();
        assert!(moved.join(".git/HEAD").exists());
        assert!(path.is_symlink());
    }

    #[test]
    fn retain_untracked_and_replaced_links_without_touching_targets() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("owner-data");
        fs::write(&target, "preserve").unwrap();
        for tracked in [false, true] {
            let dir = allocate(home.path()).unwrap();
            let link = dir.join("link");
            symlink(&target, &link).unwrap();
            let mut links = HashSet::new();
            if tracked {
                links.insert(PathBuf::from("link"));
            }
            let lease = Launcher::verified(dir, &links);
            if tracked {
                fs::rename(&link, home.path().join("original")).unwrap();
                symlink(&target, &link).unwrap();
            }
            lease.retire().unwrap();
            assert!(link.is_symlink());
            assert_eq!(fs::read_to_string(&target).unwrap(), "preserve");
        }
    }

    #[test]
    fn preserve_locks_changes_unmanaged_paths_and_uncertain_children() {
        let home = tempfile::tempdir().unwrap();
        for name in [".git/index.lock", ".git/HEAD", "new-work"] {
            let lease = create(home.path());
            let file = lease.dir.join(name);
            fs::write(&file, "preserve").unwrap();
            let _ = lease.retire();
            assert_eq!(fs::read_to_string(file).unwrap(), "preserve");
        }
        for pid in [None, Some(unsafe { libc::getpgrp() } as u32)] {
            let mut lease = create(home.path());
            let path = lease.dir.clone();
            lease.reaped(pid);
            lease.retire().unwrap();
            assert!(path.join(".git/HEAD").exists());
        }
        Launcher::unmanaged(home.path().to_owned()).retire().unwrap();
        assert!(home.path().exists());
    }
}
