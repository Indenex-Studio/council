//! Files dropped on the window. Tauri takes such a drop before WebKit does, so the page never gets a
//! `drop` event for it, and with Tauri out of the way WebKitGTK gives the page an event without the files.
//! The page is told the names and reads each file by its number. It can't name a path itself, so it reads
//! only what the user dropped.

use anyhow::{bail, Context, Result};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{DragDropEvent, Emitter, Window, WindowEvent};

const MAX: u64 = crate::projects::files::MAX_FILE as u64;

/// The latest drop: its number and its files.
#[derive(Default)]
pub struct Drops(Mutex<(u64, Vec<PathBuf>)>);

impl Drops {
    /// `at` is where they were let go, in the window's own coordinates.
    fn put(&self, dropped: &[PathBuf], at: (f64, f64)) -> serde_json::Value {
        // A dragged web link arrives here as a path too.
        let paths: Vec<PathBuf> = dropped.iter().filter(|p| p.is_absolute()).cloned().collect();
        let mut last = self.0.lock().unwrap_or_else(|p| p.into_inner());
        *last = (last.0 + 1, paths);
        json!({"drop": last.0, "names": last.1.iter().map(|p| name(p)).collect::<Vec<_>>(), "links": last.1.len() < dropped.len(), "at": at})
    }

    pub fn read(&self, drop: u64, index: usize) -> Result<Vec<u8>> {
        let path = {
            let last = self.0.lock().unwrap_or_else(|p| p.into_inner());
            if last.0 != drop { bail!("Something else was dropped since. Drop it again"); }
            last.1.get(index).context("Nothing was dropped")?.clone()
        };
        let name = name(&path);
        let meta = std::fs::metadata(&path).with_context(|| format!("Cannot read {name}"))?;
        if meta.is_dir() { bail!("{name} is a folder. Drop files instead"); }
        if !meta.is_file() { bail!("Cannot read {name}"); }
        if meta.len() > MAX { bail!("{name} is larger than {} MB", MAX / 1024 / 1024); }
        std::fs::read(&path).with_context(|| format!("Cannot read {name}"))
    }
}

fn name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into())
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    use tauri::Manager;
    if let WindowEvent::DragDrop(DragDropEvent::Drop { paths, position }) = event {
        if !paths.is_empty() {
            let _ = window.emit_to(window.label(), "files-dropped", window.state::<Drops>().put(paths, (position.x, position.y)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_of_the_latest_drop_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let (a, big) = (dir.path().join("a b.txt"), dir.path().join("big.bin"));
        std::fs::write(&a, "héllo").unwrap();
        std::fs::File::create(&big).unwrap().set_len(MAX + 1).unwrap();
        let drops = Drops::default();
        assert!(drops.read(0, 0).is_err());
        assert_eq!(drops.put(&[a.clone(), dir.path().to_path_buf(), big], (3.0, 4.0))["names"][0], "a b.txt");
        assert_eq!(drops.read(1, 0).unwrap(), "héllo".as_bytes());
        for (index, why) in [(1, "is a folder"), (2, "larger than 25 MB"), (3, "Nothing was dropped")] {
            assert!(drops.read(1, index).unwrap_err().to_string().contains(why));
        }
        assert_eq!(drops.put(&["https://example.com/page".into(), a], (3.0, 4.0)), json!({"drop": 2, "names": ["a b.txt"], "links": true, "at": [3.0, 4.0]}));
        assert_eq!(drops.read(2, 0).unwrap(), "héllo".as_bytes());
        assert!(drops.read(1, 0).is_err());
    }
}
