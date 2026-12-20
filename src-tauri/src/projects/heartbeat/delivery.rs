//! The last unpublished state of each worker, local to one Council project.
//! Kept outside worktrees, project cleanup and SQLite migrations.

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub(super) struct History {
    path: PathBuf,
    last: HashMap<String, (String, Option<String>)>,
    dirty: bool,
}

impl History {
    pub(super) fn open(data: &Path, project: &str) -> Self {
        let path = data
            .join("heartbeat-v1")
            .join(format!("{:x}.json", Sha256::digest(project)));
        let last = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { path, last, dirty: false }
    }

    /// The Git snapshot includes HEAD and the status of changed paths. Keep
    /// only a digest, never names, patches, thread text or activity timestamps.
    pub(super) fn changed(&mut self, id: &str, branch: &str, summary: &str, snapshot: Option<&str>) -> bool {
        let mut hash = Sha256::new();
        hash.update(branch);
        hash.update([0]);
        hash.update(summary);
        let key = format!("{:x}", hash.finalize());
        let git = snapshot.map(|s| format!("{:x}", Sha256::digest(s)));
        // If the extra Git query fails, still report a new summary. Losing
        // or regaining access to the snapshot is not itself a new finding.
        let fresh = match self.last.get(id) {
            Some((old, head)) if *old == key => {
                if git.is_none() || *head == git {
                    return false;
                }
                head.is_some()
            }
            _ => true,
        };
        self.last.insert(id.into(), (key, git));
        self.dirty = true;
        fresh
    }

    /// A verified clean worktree rearms the same finding. A failed check
    /// (e.g. an offline device) tells us nothing about delivery.
    pub(super) fn resolved(&mut self, id: &str) {
        self.dirty |= self.last.remove(id).is_some();
    }

    /// One atomic replacement per changed project. Keep the in-memory keys
    /// and retry next heartbeat if the data directory isn't writable.
    pub(super) fn save(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, &self.last)?;
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        self.dirty = false;
        Ok(())
    }
}
