use super::*;
use crate::state::AppState;
use crate::store::{ProjectInput, Store};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Fix {
    dir: tempfile::TempDir,
    st: AppState,
    project: String,
    events: Arc<Mutex<Vec<String>>>,
}

fn fix() -> Fix {
    let dir = tempfile::tempdir().unwrap();
    let paths = crate::paths::Paths::under(&dir.path().join("council"));
    paths.ensure().unwrap();
    let st = AppState::new(paths, Store::in_memory().unwrap(), Default::default());
    let events: Arc<Mutex<Vec<String>>> = Default::default();
    let seen = events.clone();
    let _ = st.sink_cell.set(Arc::new(move |name, p| seen.lock().unwrap().push(format!("{name} {}", p["project_id"].as_str().unwrap_or("")))));
    let project = add_project(&st, "Orchard");
    Fix { dir, st, project, events }
}

fn add_project(st: &AppState, name: &str) -> String {
    st.store.create_project(&ProjectInput { name: name.into(), short: name.to_lowercase(), ..Default::default() }).unwrap().id
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    b.extend(w.to_be_bytes());
    b.extend(h.to_be_bytes());
    b.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    b
}

fn webp(chunk: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = b"RIFF\0\0\0\0WEBP".to_vec();
    b.extend(chunk);
    b.extend((body.len() as u32).to_le_bytes());
    b.extend(body);
    b
}

impl Fix {
    fn src(&self) -> PathBuf {
        self.dir.path().join("source")
    }
    fn write(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let p = self.src().join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }
    fn some_files(&self) {
        self.write("data/items.json", r#"{"items":["bell"]}"#);
        self.write("docs/orchard.md", "# Orchard\n");
        self.write("docs/gate.md", "# Gate\n");
        self.write("art/bell.png", png(40, 30));
    }
    /// A catalog of what is in the folder now.
    fn catalog(&self, paths: &[&str]) {
        let files: Vec<_> = paths.iter().map(|p| {
            let b = fs::read(self.src().join(p)).unwrap();
            json!({"path": p, "bytes": b.len(), "sha256": import::sha256(&b)})
        }).collect();
        self.write("catalog.json", json!({"project": "Orchard", "snapshot": "2026-01-02", "files": files}).to_string());
    }
    fn path(&self) -> String {
        self.src().display().to_string()
    }
    fn preview(&self) -> ImportPreview {
        import::preview(&self.st, &self.project, &self.path()).unwrap()
    }
    fn import(&self) -> DesignState {
        let p = self.preview();
        import::import(&self.st, &self.project, &self.path(), &p.revision).unwrap()
    }
    fn skipped(&self) -> BTreeMap<String, String> {
        self.preview().skipped.into_iter().map(|s| (s.path, s.reason)).collect()
    }
    fn revisions(&self) -> PathBuf {
        store::revisions_dir(&self.st, &self.project)
    }
    fn folders(&self) -> usize {
        fs::read_dir(self.revisions()).map(|d| d.count()).unwrap_or(0)
    }
    fn save(&self, id: Option<&str>, kind: &str, data: serde_json::Value) -> anyhow::Result<Entry> {
        store::save_entry(&self.st, &self.project, NewEntry { id: id.map(String::from), kind: kind.into(), subject: Some("bell".into()), revision: "r".into(), data })
    }
}

fn said<T>(r: anyhow::Result<T>, part: &str) {
    let e = format!("{:#}", r.err().expect("an error"));
    assert!(e.contains(part), "{e:?} doesn't say {part:?}");
}

#[test]
fn the_same_folder_twice_is_one_revision() {
    let f = fix();
    f.some_files();
    f.catalog(&["data/items.json", "docs/orchard.md"]);
    let p = f.preview();
    assert_eq!((p.label.as_str(), p.files, p.same), ("Orchard, 2026-01-02", 5, false));
    assert_eq!(p.added.len(), 5);
    assert!(p.skipped.is_empty() && !f.revisions().exists(), "a preview stores nothing");
    let one = f.import();
    assert_eq!(one.current.as_deref(), Some(p.revision.as_str()));
    assert!(f.preview().same);
    let two = f.import();
    assert_eq!((two.revisions, f.folders()), (one.revisions, 1));
    // Elsewhere, and one folder deeper, as an archive unpacks.
    let deeper = f.dir.path().join("archive");
    fs::create_dir(&deeper).unwrap();
    fs::write(deeper.join("note.md"), "x").unwrap();
    fs::rename(f.src(), deeper.join("inner")).unwrap();
    let p = import::preview(&f.st, &f.project, deeper.to_str().unwrap()).unwrap();
    assert!(p.same);
    assert_eq!(p.skipped[0].path, "note.md");
    let files = store::files(&f.st, &f.project, &p.revision).unwrap();
    let bell = files.iter().find(|x| x.path == "art/bell.png").unwrap();
    assert_eq!((bell.kind.as_str(), bell.width, bell.height), ("image", Some(40), Some(30)));
}

#[test]
fn a_preview_tells_added_changed_removed_and_renamed_apart() {
    let f = fix();
    f.some_files();
    let first = f.import();
    f.write("data/items.json", r#"{"items":["bell","lamp"]}"#);
    f.write("docs/new.md", "new");
    fs::rename(f.src().join("docs/orchard.md"), f.src().join("docs/flooded.md")).unwrap();
    fs::remove_file(f.src().join("docs/gate.md")).unwrap();
    let p = f.preview();
    assert_eq!(p.added, ["docs/new.md"]);
    assert_eq!(p.changed, ["data/items.json"]);
    assert_eq!(p.removed, ["docs/gate.md"]);
    assert_eq!(p.renamed, [("docs/orchard.md".to_string(), "docs/flooded.md".to_string())]);
    let second = f.import();
    assert_eq!((second.revisions.len(), second.current.as_deref()), (2, Some(p.revision.as_str())));
    let same = |r: &str| fs::metadata(f.revisions().join(r).join("files/art/bell.png")).unwrap().ino();
    let old = first.current.unwrap();
    assert_eq!(same(&old), same(&p.revision), "an unchanged file is stored once");
    assert_eq!(store::switch(&f.st, &f.project, &old).unwrap().current, Some(old.clone()));
    assert_eq!(store::texts(&f.st, &f.project, &old, &["docs/gate.md".into(), "docs/orchard.md".into()]).unwrap(), ["# Gate\n", "# Orchard\n"]);
    assert_eq!(f.preview().added, ["docs/new.md"], "compared with the open revision");
}

#[test]
fn files_that_differ_from_the_catalog_are_left_out() {
    let f = fix();
    f.some_files();
    f.write("docs/gone.md", "soon gone");
    f.catalog(&["data/items.json", "docs/orchard.md", "docs/gate.md", "docs/gone.md"]);
    f.write("docs/orchard.md", "# orchard\n"); // as long as before
    f.write("docs/gate.md", "# Gate, longer\n");
    fs::remove_file(f.src().join("docs/gone.md")).unwrap();
    let s = f.skipped();
    assert_eq!(s.len(), 3, "{s:?}");
    assert!(s["docs/orchard.md"].contains("checksums differ"));
    assert!(s["docs/gate.md"].contains("size"));
    assert!(s["docs/gone.md"].contains("not in the folder"));
    let done = f.import();
    let kept = f.revisions().join(done.current.unwrap()).join("files/docs");
    assert!(!kept.join("orchard.md").exists() && !kept.join("gate.md").exists());
    f.write("catalog.json", "{\"files\": [");
    said(import::preview(&f.st, &f.project, &f.path()), "catalog.json is damaged");
}

#[test]
fn links_and_paths_outside_the_folder_are_refused() {
    let f = fix();
    f.some_files();
    fs::write(f.dir.path().join("secret.md"), "secret").unwrap();
    fs::create_dir(f.dir.path().join("private")).unwrap();
    fs::write(f.dir.path().join("private/secret.md"), "secret").unwrap();
    symlink("../secret.md", f.src().join("link.md")).unwrap();
    symlink("../private", f.src().join("folder")).unwrap();
    f.write(".git/config.md", "x");
    f.write(".hidden.md", "x");
    let hash = import::sha256(b"secret");
    let list: Vec<_> = ["../secret.md", "/etc/passwd.md", "docs/../../secret.md", "folder/secret.md", ".hidden.md", "docs/./gate.md"].iter().map(|p| json!({"path": p, "bytes": 6, "sha256": hash})).collect();
    f.write("catalog.json", json!({"files": list}).to_string());
    let s = f.skipped();
    for p in ["../secret.md", "/etc/passwd.md", "docs/../../secret.md", "docs/./gate.md"] {
        assert!(s[p].contains("isn't inside"), "{p}");
    }
    for p in ["link.md", "folder"] {
        assert!(s[p].contains("Links"), "{p}");
    }
    for p in [".git", ".hidden.md"] {
        assert!(s[p].contains("Hidden"), "{p}");
    }
    assert_eq!((s.len(), f.preview().skipped.len()), (8, 8), "one reason each");
    let id = f.import().current.unwrap();
    for p in ["../secret.md", "link.md", "folder/secret.md", "docs/../docs/gate.md", "../manifest.json", "/etc/passwd"] {
        assert!(store::texts(&f.st, &f.project, &id, &[p.into()]).is_err(), "{p}");
    }
    // Swapped after the folder was listed: opening goes step by step and follows nothing.
    let root = import::open_dir(&f.src()).unwrap();
    for p in ["link.md", "folder/secret.md", "../secret.md"] {
        assert!(import::open_in(&root, p).is_err(), "{p}");
    }
    assert!(import::open_in(&root, "docs/gate.md").is_ok());
    said(import::preview(&f.st, &f.project, "source"), "full path");
    said(import::preview(&f.st, &f.project, &format!("{}/../private", f.path())), "full path");
}

#[test]
fn pages_scripts_and_damaged_files_are_left_out() {
    let f = fix();
    f.some_files();
    f.write("START.html", "<script>alert(1)</script>");
    f.write("tool.py", "print(1)");
    f.write("notes.txt", "x");
    f.write("bad.md", [0xFF, 0xFE, 0x00]);
    f.write("art/page.png", "<html>");
    f.write("art/other.webp", png(4, 4));
    f.write("art/wide.png", png(16_385, 4));
    f.write("art/none.png", png(0, 4));
    f.write("art/cut.png", &png(4, 4)[..18]);
    f.write("clip.mp4", "not a video");
    let big = fs::File::create(f.src().join("big.json")).unwrap();
    big.set_len(8 * 1024 * 1024 + 1).unwrap();
    let s = f.skipped();
    for (p, why) in [("START.html", "Interactive"), ("tool.py", "Scripts"), ("notes.txt", "type of file"), ("bad.md", "UTF-8"), ("art/page.png", "doesn't match"), ("art/other.webp", "doesn't match"),
        ("art/wide.png", "16385 × 4"), ("art/none.png", "damaged"), ("art/cut.png", "damaged"), ("clip.mp4", "doesn't match"), ("big.json", "8 MB")] {
        assert!(s[p].contains(why), "{p}: {}", s[p]);
    }
    assert_eq!(s.len(), 11);
    let id = f.import().current.unwrap();
    let kept = f.revisions().join(&id).join("files");
    assert!(!kept.join("START.html").exists() && !kept.join("art/page.png").exists() && kept.join("art/bell.png").exists());
}

#[test]
fn picture_sizes_are_read_from_every_format() {
    let f = fix();
    let mut gif = b"GIF89a".to_vec();
    gif.extend([44, 1, 200, 0]);
    // An application block before the frame that says the size, as cameras write it.
    let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE1, 0, 6, 1, 2, 3, 4, 0xFF, 0xC2, 0, 17, 8];
    jpg.extend([0, 200, 1, 44, 3]);
    let lossless = (299u32 | 199 << 14).to_le_bytes();
    f.write("a.gif", gif);
    f.write("b.jpg", jpg);
    f.write("c.webp", webp(b"VP8 ", &[0, 0, 0, 0x9D, 1, 0x2A, 44, 1, 200, 0]));
    f.write("d.webp", webp(b"VP8L", &[&[0x2F][..], &lossless].concat()));
    f.write("e.webp", webp(b"VP8X", &[0, 0, 0, 0, 43, 1, 0, 199, 0, 0]));
    f.write("f.png", png(300, 200));
    let id = f.import().current.unwrap();
    let files = store::files(&f.st, &f.project, &id).unwrap();
    assert_eq!(files.len(), 6);
    for x in files {
        assert_eq!((x.width, x.height), (Some(300), Some(200)), "{}", x.path);
    }
}

#[test]
fn an_interrupted_import_leaves_nothing_active_and_is_cleaned_up() {
    let f = fix();
    f.some_files();
    let p = f.preview();
    // Killed halfway: a partial folder. Killed right before the database knew: a revision without a row.
    fs::create_dir_all(f.revisions().join(".partial-old/revision/files")).unwrap();
    let broken = f.revisions().join(&p.revision);
    fs::create_dir_all(broken.join("files")).unwrap();
    fs::write(broken.join("manifest.json"), "[").unwrap();
    let s = store::state(&f.st, &f.project).unwrap();
    assert!(s.current.is_none() && s.revisions.is_empty());
    assert!(store::files(&f.st, &f.project, &p.revision).is_err());
    let s = f.import();
    assert_eq!((s.current, f.folders()), (Some(p.revision.clone()), 1));
    // A restored backup has the rows and not the files.
    fs::remove_dir_all(f.revisions()).unwrap();
    let s = store::state(&f.st, &f.project).unwrap();
    assert!(s.current.is_none() && s.revisions.is_empty());
    assert!(!f.preview().same);
    assert_eq!(f.import().current, Some(p.revision.clone()));
    // A copy that was changed on disk isn't shown as the original.
    fs::write(f.revisions().join(&p.revision).join("files/docs/gate.md"), "# Gata\n").unwrap();
    said(store::texts(&f.st, &f.project, &p.revision, &["docs/gate.md".into()]), "damaged");
    // Importing the folder again repairs it, also when the damaged file has the same length.
    let copy = f.revisions().join(&p.revision).join("files/docs/gate.md");
    let good = fs::read(f.src().join("docs/gate.md")).unwrap();
    fs::write(&copy, vec![b'x'; good.len()]).unwrap();
    assert!(!f.preview().same);
    f.import();
    assert_eq!(fs::read(&copy).unwrap(), good);
    assert!(f.preview().same);
    assert_eq!(f.folders(), 1);
}

#[test]
fn a_cancelled_import_leaves_nothing_and_only_one_runs() {
    let f = fix();
    f.some_files();
    let p = f.preview();
    let run = import::Running::start(&f.project).unwrap();
    said(import::preview(&f.st, &f.project, &f.path()), "still reading");
    said(import::import(&f.st, &f.project, &f.path(), &p.revision), "still reading");
    said(store::clear(&f.st, &f.project), "still reading");
    import::cancel(&f.project);
    said(import::import_as(&f.st, &run, &f.path(), &p.revision), "Cancelled");
    assert_eq!(f.folders(), 0);
    drop(run);
    import::cancel(&f.project); // nothing runs: nothing happens
    assert_eq!(f.import().revisions.len(), 1);
}

#[test]
fn a_folder_that_changed_after_the_preview_is_not_imported() {
    let f = fix();
    f.some_files();
    let p = f.preview();
    f.write("docs/gate.md", "# Another gate\n");
    said(import::import(&f.st, &f.project, &f.path(), &p.revision), "changed since the preview");
    assert_eq!(f.folders(), 0);
    assert!(store::state(&f.st, &f.project).unwrap().current.is_none());
    fs::remove_dir_all(f.src()).unwrap();
    f.write("only.html", "x");
    let p = f.preview();
    assert_eq!((p.files, p.skipped.len()), (0, 1));
    said(import::import(&f.st, &f.project, &f.path(), &p.revision), "nothing in this folder");
}

#[test]
fn one_project_never_reads_anothers_files_or_entries() {
    let f = fix();
    f.some_files();
    let id = f.import().current.unwrap();
    let note = f.save(None, "note", json!({"text": "Ring it"})).unwrap();
    let other = add_project(&f.st, "Harbour");
    assert!(store::files(&f.st, &other, &id).is_err());
    assert!(store::texts(&f.st, &other, &id, &["docs/gate.md".into()]).is_err());
    assert!(store::media(&f.st, &other, &id, "art/bell.png").is_err());
    assert!(store::switch(&f.st, &other, &id).is_err());
    assert!(store::delete_entry(&f.st, &other, &note.id).is_err());
    let edit = NewEntry { id: Some(note.id.clone()), kind: "note".into(), subject: None, revision: id.clone(), data: json!({"text": "Mine"}) };
    assert!(store::save_entry(&f.st, &other, edit).is_err());
    assert!(store::state(&f.st, &other).unwrap().entries.is_empty());
    for r in ["", "..", "../../x", &"0".repeat(64)] {
        assert!(store::files(&f.st, &f.project, r).is_err());
    }
    assert!(store::enable(&f.st, "nobody", true).is_err());
    assert!(import::preview(&f.st, "nobody", &f.path()).is_err());
    assert!(store::media(&f.st, &f.project, &id, "art/bell.png").unwrap().starts_with("data:image/png;base64,iVBOR"));
    assert!(store::media(&f.st, &f.project, &id, "docs/gate.md").is_err());
    // The same rules when the window loads a picture by its address.
    let get = |project: &str, revision: &str, path: &str| crate::visuals::respond(&f.st, &format!("/design/{project}/{revision}/{path}"), None);
    let bell = get(&f.project, &id, "art%2Fbell.png");
    assert_eq!((bell.status().as_u16(), bell.headers()["content-type"].to_str().unwrap()), (200, "image/png"));
    assert!(bell.body().starts_with(b"\x89PNG"));
    for (project, revision, path) in [(&other, id.as_str(), "art%2Fbell.png"), (&f.project, "..", "art%2Fbell.png"), (&f.project, &id, "docs%2Fgate.md"), (&f.project, &id, "..%2Fmanifest.json"), (&f.project, &id, "")] {
        assert_eq!(get(project, revision, path).status().as_u16(), 404, "{project}/{revision}/{path}");
    }
    assert!(store::texts(&f.st, &f.project, &id, &["art/bell.png".into()]).is_err());
}

#[test]
fn a_large_video_is_refused_with_a_reason() {
    let f = fix();
    let mut head = b"\0\0\0\x18ftypisom".to_vec();
    head.resize(64, 0);
    f.write("clip.mp4", head);
    fs::OpenOptions::new().write(true).open(f.src().join("clip.mp4")).unwrap().set_len(store::MAX_MEDIA + 1).unwrap();
    let id = f.import().current.unwrap();
    said(store::media(&f.st, &f.project, &id, "clip.mp4"), "larger than 64 MB");
}

#[test]
fn decisions_are_only_added() {
    let f = fix();
    let yes = json!({"verdict": "approve", "scope": "concept", "reason": "Reads well"});
    let d = f.save(None, "decision", yes.clone()).unwrap();
    assert_eq!((d.by.as_str(), d.created_at), ("User", d.updated_at));
    said(f.save(Some(&d.id), "decision", json!({"verdict": "reject", "scope": "concept", "reason": "x"})), "can't be changed");
    said(f.save(Some(&d.id), "note", json!({"text": "x"})), "can't be changed");
    said(store::delete_entry(&f.st, &f.project, &d.id), "can't be deleted");
    assert_eq!(store::state(&f.st, &f.project).unwrap().entries, [d]);

    let n = f.save(None, "note", json!({"text": "One"})).unwrap();
    let m = f.save(Some(&n.id), "note", json!({"text": "Two"})).unwrap();
    assert_eq!((m.id.as_str(), m.created_at, m.data["text"].as_str()), (n.id.as_str(), n.created_at, Some("Two")));
    assert!(f.save(Some(&n.id), "decision", yes).is_err(), "a note can't become a decision");
    store::delete_entry(&f.st, &f.project, &n.id).unwrap();
    assert!(f.save(Some(&n.id), "note", json!({"text": "Back"})).is_err());
    assert!(f.save(None, "secret", json!({})).is_err());
    assert!(f.save(None, "note", json!("text")).is_err());
    assert!(f.save(None, "stage", json!({"stage": "Shipped"})).is_err());
    said(f.save(None, "note", json!({"text": "x".repeat(65 * 1024)})), "64 KB");
    let events = f.events.lock().unwrap();
    assert_eq!(*events, vec![format!("design-changed {}", f.project); 4]);
}

#[test]
fn clearing_keeps_what_people_wrote_and_deleting_the_project_does_not() {
    let f = fix();
    f.some_files();
    assert!(store::enable(&f.st, &f.project, true).unwrap().enabled);
    f.import();
    f.save(None, "stage", json!({"stage": "Design"})).unwrap();
    let s = store::clear(&f.st, &f.project).unwrap();
    assert!(s.enabled && s.current.is_none() && s.revisions.is_empty() && s.entries.len() == 1);
    assert!(!f.revisions().exists() && f.src().join("docs/gate.md").exists());
    store::clear(&f.st, &f.project).unwrap();
    f.import();
    f.st.store.delete_project(&f.project).unwrap();
    let left: i64 = f.st.store.conn().query_row(
        "SELECT (SELECT count(*) FROM design_projects) + (SELECT count(*) FROM design_revisions) + (SELECT count(*) FROM design_entries)", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
}

#[test]
fn answers_have_the_shapes_the_window_expects() {
    let f = fix();
    f.write("docs/a.md", "\u{feff}# A");
    let keys = |v: serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<std::collections::BTreeSet<_>>();
    let set = |k: &[&str]| k.iter().map(|s| s.to_string()).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(keys(serde_json::to_value(f.preview()).unwrap()), set(&["revision", "label", "files", "bytes", "added", "changed", "removed", "renamed", "skipped", "same"]));
    let s = f.import();
    let id = s.current.clone().unwrap();
    assert_eq!(keys(serde_json::to_value(&s).unwrap()), set(&["enabled", "current", "revisions", "entries"]));
    assert_eq!(keys(serde_json::to_value(&s.revisions[0]).unwrap()), set(&["id", "label", "imported_at", "files", "bytes"]));
    assert_eq!(keys(serde_json::to_value(&store::files(&f.st, &f.project, &id).unwrap()[0]).unwrap()), set(&["path", "bytes", "sha256", "kind"]));
    let e = f.save(None, "note", json!({"text": "x"})).unwrap();
    assert_eq!(keys(serde_json::to_value(e).unwrap()), set(&["id", "kind", "subject", "revision", "data", "by", "created_at", "updated_at"]));
    assert_eq!(store::texts(&f.st, &f.project, &id, &["docs/a.md".into()]).unwrap(), ["# A"]);
    assert!(Path::new(&f.revisions().join(id).join("files/docs/a.md")).exists());
}
