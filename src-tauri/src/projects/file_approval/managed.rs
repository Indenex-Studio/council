//! Stage only in a pinned checkout root. No existing pathname is opened for
//! writing. All bytes are written to an anonymous inode before publication.
mod landlock;
use super::{Action, Identity, VerifiedOperation};
use anyhow::{ensure, Context, Result};
use std::ffi::{CStr, CString};
use std::fs::{File, Permissions};
use std::io::{Read, Write};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, PermissionsExt},
    io::{AsRawFd, FromRawFd},
};
use std::path::Path;

const LIMIT: usize = 1024 * 1024;

fn range(s: &str, sign: char) -> Option<(usize, usize)> {
    let s = s.strip_prefix(sign)?;
    let (start, len) = s.split_once(',').unwrap_or((s, "1"));
    let len = len.parse::<usize>().ok()?;
    Some((
        start
            .parse::<usize>()
            .ok()?
            .checked_sub(usize::from(len != 0))?,
        len,
    ))
}

// Strict, bounded unified hunks. Never search for a similar line, run Git,
// infer newline markers, or allow a header to select a second path.
fn apply(base: &str, patch: &str) -> Option<String> {
    if !base.ends_with('\n') || base.contains(['\r', '\0']) || patch.contains('\r') {
        return None;
    }
    let original: Vec<_> = base.lines().collect();
    let mut output = Vec::new();
    let patch = patch
        .strip_prefix("--- original\n+++ modified\n")
        .unwrap_or(patch);
    let mut lines = patch.lines();
    let mut cursor = 0;
    while let Some(header) = lines.next() {
        let (left, right) = header
            .strip_prefix("@@ ")?
            .strip_suffix(" @@")?
            .split_once(' ')?;
        let (old, mut take) = range(left, '-')?;
        let (new, mut give) = range(right, '+')?;
        // Require actual preimage evidence, even for an insertion.
        if take == 0 || give == 0 {
            return None;
        }
        output.extend_from_slice(original.get(cursor..old)?);
        if new != output.len() {
            return None;
        }
        cursor = old;
        while take > 0 || give > 0 {
            let row = lines.next()?;
            let text = row.get(1..)?;
            match row.as_bytes()[0] {
                b' ' | b'-' => {
                    take = take.checked_sub(1)?;
                    if original.get(cursor)? != &text {
                        return None;
                    }
                    cursor += 1;
                    if row.starts_with('-') {
                        continue;
                    }
                }
                b'+' => {}
                _ => return None,
            }
            give = give.checked_sub(1)?;
            output.push(text);
        }
    }
    output.extend_from_slice(original.get(cursor..)?);
    let result = output.join("\n") + "\n";
    (result != base && result.len() <= LIMIT && !result.trim().is_empty()).then_some(result)
}

fn fd(n: i32) -> Result<File> {
    if n < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: caller passed ownership of a successful open.
    Ok(unsafe { File::from_raw_fd(n) })
}

fn directory(root: &Path, expected: &Identity) -> Result<File> {
    let mut dir = File::open("/")?;
    for part in root.strip_prefix("/")?.iter() {
        let name = CString::new(part.as_bytes())?;
        // SAFETY: each component is a live C string and dir is held across openat.
        dir = fd(unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_PATH | libc::O_CLOEXEC,
            )
        })?;
    }
    let m = dir.metadata()?;
    ensure!(
        (m.dev(), m.ino()) == (expected.0, expected.1),
        "checkout changed"
    );
    Ok(dir)
}

fn leaf(dir: &File, name: &CStr) -> Result<File> {
    beneath(dir, name, libc::O_RDONLY | libc::O_NONBLOCK)
}

fn beneath(dir: &File, name: &CStr, flags: i32) -> Result<File> {
    // SAFETY: no symlinks, magic links, or mount crossings.
    #[repr(C)]
    struct How {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    let how = How {
        flags: (flags | libc::O_NOFOLLOW | libc::O_CLOEXEC) as u64,
        mode: 0,
        resolve: 0x01 | 0x04 | 0x08, // NO_XDEV | NO_SYMLINKS | BENEATH
    };
    fd(unsafe {
        libc::syscall(
            libc::SYS_openat2,
            dir.as_raw_fd(),
            name.as_ptr(),
            &how,
            std::mem::size_of::<How>(),
        ) as i32
    })
}

fn check(file: &File, expected: &Identity) -> Result<u32> {
    let m = file.metadata()?;
    ensure!(
        m.is_file()
            && m.nlink() == 1
            && m.len() <= LIMIT as u64
            && m.uid() == unsafe { libc::geteuid() }
            && matches!(m.mode() & 0o7777, 0o600 | 0o644 | 0o664)
            && Identity(m.dev(), m.ino(), m.ctime(), m.ctime_nsec()) == *expected,
        "preimage changed"
    );
    Ok(m.mode() & 0o777)
}

/// Once a staging name is visible, it can refer to a different file at
/// any instant. Never delete by name, including after a failed transfer.
#[derive(Debug)]
pub(crate) struct StagingFailure;

impl std::fmt::Display for StagingFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Publication failed. Automatic cleanup was unsafe. Check the target and any .council-patch-* entry at the checkout root before retrying.")
    }
}
impl std::error::Error for StagingFailure {}

struct Parent {
    relative: CString,
    pinned: File,
}

pub(crate) struct Prepared {
    dir: File,
    parent: Option<Parent>,
    name: CString,
    bytes: String,
    mode: u32,
    is_create: bool,
}

impl VerifiedOperation {
    pub(crate) fn supported(&self) -> bool {
        // Linux has no unlink-if-same-inode operation. An exchange would
        // leave a visible original that cannot safely be discarded.
        self.eligible()
            && self.changes[0].action == Action::Create
            && (self.changes[0].path.parent() == Some(&self.root) || landlock::available())
    }

    fn eligible(&self) -> bool {
        let [c] = self.changes.as_slice() else {
            return false;
        };
        let Ok(rel) = c.path.strip_prefix(&self.root) else {
            return false;
        };
        if c.scratch
            || rel.iter().any(|p| {
                let name = p.to_string_lossy().to_ascii_lowercase();
                name.starts_with('.')
                    || [
                        "credentials",
                        "secret",
                        "token",
                        "id_rsa",
                        "id_ed25519",
                        ".pem",
                        ".key",
                    ]
                    .iter()
                    .any(|s| name.contains(s))
            })
        {
            return false;
        }
        let nested = rel.components().count() > 1;
        let first = rel.iter().next().and_then(|p| p.to_str());
        let fixture = rel.starts_with("tests/fixtures")
            || rel.starts_with("src-tauri/tests/fixtures")
            || rel.starts_with("fixtures");
        match rel.extension().and_then(|s| s.to_str()) {
            Some("md" | "txt" | "rst") => {
                !nested || matches!(first, Some("docs" | "src" | "tests" | "fixtures"))
            }
            Some(
                "rs" | "ts" | "tsx" | "js" | "jsx" | "svelte" | "py" | "css" | "go" | "c" | "h"
                | "cpp",
            ) => {
                (!nested && rel != Path::new("build.rs"))
                    || matches!(first, Some("src" | "tests" | "fixtures"))
                    || rel.starts_with("src-tauri/src")
                    || rel.starts_with("src-tauri/tests")
            }
            Some("json" | "jsonl" | "csv" | "xml") => fixture,
            _ => false,
        }
    }

    pub(crate) fn prepare(&self) -> Result<Prepared> {
        ensure!(self.supported(), "unsupported target");
        let patch = self.read_patch()?;
        if patch.parent.is_some() {
            // A VERSION response alone does not prove restriction is allowed.
            landlock::run(&patch.dir, || Ok(()))?;
        }
        Ok(patch)
    }

    // Read and validate the exact preimage independently of the publication
    // capability. Every nested transfer still installs a fresh kernel rule.
    fn read_patch(&self) -> Result<Prepared> {
        ensure!(self.eligible(), "unsupported target");
        let change = &self.changes[0];
        let ids = &self.identities[0];
        let index = ids
            .len()
            .checked_sub(if change.action == Action::Create {
                1
            } else {
                2
            })
            .context("missing identity")?;
        let root_index = self
            .root
            .strip_prefix("/")?
            .iter()
            .count()
            .checked_sub(1)
            .context("invalid root")?;
        let relative = change
            .path
            .strip_prefix(&self.root)?
            .parent()
            .context("missing parent")?;
        ensure!(
            index == root_index + relative.iter().count(),
            "missing directory"
        );
        let dir = directory(&self.root, &ids[root_index])?;
        let parent = if relative.as_os_str().is_empty() {
            None
        } else {
            let relative = CString::new(relative.as_os_str().as_bytes())?;
            let pinned = beneath(&dir, &relative, libc::O_DIRECTORY | libc::O_PATH)?;
            let m = pinned.metadata()?;
            ensure!(
                (m.dev(), m.ino()) == (ids[index].0, ids[index].1),
                "parent changed"
            );
            Some(Parent { relative, pinned })
        };
        let target = parent.as_ref().map_or(&dir, |p| &p.pinned);
        let name = CString::new(change.path.file_name().context("missing name")?.as_bytes())?;
        let (bytes, mode) = match change.action {
            Action::Create => (change.diff.clone(), 0o600),
            Action::Edit => {
                let file = leaf(target, &name)?;
                let expected = &ids[index + 1];
                let mode = check(&file, expected)?;
                let mut base = String::new();
                (&file).take(LIMIT as u64 + 1).read_to_string(&mut base)?;
                ensure!(base.len() <= LIMIT, "oversize");
                check(&file, expected)?;
                (apply(&base, &change.diff).context("patch mismatch")?, mode)
            }
        };
        Ok(Prepared {
            dir,
            parent,
            name,
            bytes,
            mode,
            is_create: change.action == Action::Create,
        })
    }
}

impl Prepared {
    fn link(&self, temp: &File, name: &CStr) -> Result<()> {
        // SAFETY: a direct child, no replace, no traversal. Never use /proc paths.
        let rc = unsafe {
            libc::linkat(
                temp.as_raw_fd(),
                c"".as_ptr(),
                self.dir.as_raw_fd(),
                name.as_ptr(),
                libc::AT_EMPTY_PATH,
            )
        };
        ensure!(rc == 0, "cannot publish");
        Ok(())
    }

    fn target(&self) -> &File {
        self.parent.as_ref().map_or(&self.dir, |p| &p.pinned)
    }

    fn current_parent(&self) -> Result<()> {
        if let Some(p) = &self.parent {
            let live =
                beneath(&self.dir, &p.relative, libc::O_DIRECTORY | libc::O_PATH)?.metadata()?;
            let expected = p.pinned.metadata()?;
            ensure!(
                (live.dev(), live.ino()) == (expected.dev(), expected.ino()),
                "parent changed"
            );
        }
        Ok(())
    }

    // The only operation consuming a staging name is the non-replacing
    // publication itself, under the cross-directory rename lock.
    fn transfer(&self, stage: &CStr) -> Result<()> {
        landlock::run(&self.dir, || {
            self.current_parent()?;
            // SAFETY: both names are single components, both fds held live.
            let rc = unsafe {
                libc::renameat2(
                    self.dir.as_raw_fd(),
                    stage.as_ptr(),
                    self.target().as_raw_fd(),
                    self.name.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            };
            ensure!(rc == 0, "publication refused");
            Ok(())
        })
    }

    fn anonymous(&self) -> Result<File> {
        ensure!(
            self.is_create,
            "Managed edits are disabled because safe cleanup is unavailable."
        );
        self.current_parent()?;
        // SAFETY: O_TMPFILE creates an unnamed regular file in this filesystem.
        let mut temp = fd(unsafe {
            libc::openat(
                self.dir.as_raw_fd(),
                c".".as_ptr(),
                libc::O_RDWR | libc::O_TMPFILE | libc::O_CLOEXEC,
                0o600u32,
            )
        })?;
        temp.write_all(self.bytes.as_bytes())?;
        temp.set_permissions(Permissions::from_mode(self.mode))?;
        Ok(temp)
    }

    pub(crate) fn publish(self) -> Result<()> {
        let temp = self.anonymous()?;
        if self.parent.is_none() {
            return self.link(&temp, &self.name);
        }
        self.publish_staged(&temp, |stage| self.transfer(stage))
    }

    fn publish_staged(
        &self,
        temp: &File,
        transfer: impl FnOnce(&CStr) -> Result<()>,
    ) -> Result<()> {
        let expected = temp.metadata()?;
        let same = |parent: &File, name: &CStr| {
            leaf(parent, name)
                .and_then(|file| Ok(file.metadata()?))
                .is_ok_and(|actual| {
                    actual.dev() == expected.dev()
                        && actual.ino() == expected.ino()
                        && actual.nlink() == 1
                })
        };
        let stage = CString::new(format!(".council-patch-{}", uuid::Uuid::new_v4()))?;
        self.link(temp, &stage)?;
        // No cleanup guard or retry after this point. A failed rename can
        // leave our inode, an unrelated replacement, or no name at all.
        if !same(&self.dir, &stage)
            || transfer(&stage).is_err()
            || self.current_parent().is_err()
            || !same(self.target(), &self.name)
        {
            return Err(StagingFailure.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::verify;
    use super::*;
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink};

    fn op(root: &Path, name: &str, diff: &str, kind: &str) -> VerifiedOperation {
        verify(
            root,
            &json!([{"path":name,"diff":diff,"kind":{"type":kind}}]),
        )
        .unwrap()
    }

    #[test]
    fn managed_edit_denial_preserves_open_writer_and_unrelated_entry() {
        use std::os::unix::fs::FileExt;
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let target = root.join("notes.md");
        let unrelated = root.join(".council-patch-unrelated");
        fs::write(&target, "old\n").unwrap();
        fs::write(&unrelated, "untouched").unwrap();
        let edit = op(root, "notes.md", "@@ -1 +1 @@\n-old\n+new\n", "update");
        assert!(!edit.supported());
        assert!(edit.prepare().is_err());
        assert!(edit.policy_request().is_none());
        let preview = edit.read_patch().unwrap();
        let writer = fs::OpenOptions::new().write(true).open(&target).unwrap();
        assert!(preview
            .publish()
            .unwrap_err()
            .to_string()
            .contains("safe cleanup"));
        writer.write_all_at(b"concurrent\n", 0).unwrap();
        assert_eq!(
            writer.metadata().unwrap().ino(),
            fs::metadata(&target).unwrap().ino()
        );
        assert_eq!(fs::read_to_string(target).unwrap(), "concurrent\n");
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "untouched");
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    }

    #[test]
    fn managed_atomic_save_after_transfer_never_rolls_back_visible_target() {
        // Inject at the boundary between transfer and final target validation.
        // The root-only fixture exercises the post-check without assuming
        // Landlock support or enabling an edit exchange.
        for saved in ["editor saved\n", "reviewed\n"] {
            let d = tempfile::tempdir().unwrap();
            let root = d.path();
            let target = root.join("notes.md");
            let scratch = root.join("editor.tmp");
            let patch = op(root, "notes.md", "reviewed\n", "add").prepare().unwrap();
            let temp = patch.anonymous().unwrap();
            fs::write(&scratch, saved).unwrap();
            let editor = File::open(&scratch).unwrap();
            let mut retained = None;
            let failure = patch
                .publish_staged(&temp, |name| {
                    let stage = root.join(name.to_str().unwrap());
                    fs::rename(&stage, &target)?;
                    assert_eq!(fs::metadata(&target)?.ino(), temp.metadata()?.ino());
                    // Another writer now owns the former staging name. A stale
                    // rollback would swap that file with the editor's fresh inode.
                    fs::write(&stage, "unrelated\n")?;
                    let prior = File::open(&stage)?;
                    retained = Some((stage, prior));
                    std::thread::scope(|s| {
                        s.spawn(|| fs::rename(&scratch, &target)).join().unwrap()
                    })?;
                    Ok(())
                })
                .unwrap_err();
            assert!(failure.is::<StagingFailure>());
            let (stage, prior) = retained.unwrap();
            assert_eq!(
                fs::metadata(&target).unwrap().ino(),
                editor.metadata().unwrap().ino()
            );
            assert_eq!(fs::read_to_string(&target).unwrap(), saved);
            assert_eq!(
                fs::metadata(&stage).unwrap().ino(),
                prior.metadata().unwrap().ino()
            );
            assert_eq!(fs::read_to_string(stage).unwrap(), "unrelated\n");
            assert_eq!(fs::read_dir(root).unwrap().count(), 2);
        }
    }

    #[test]
    fn managed_atomic_save_during_edit_review_keeps_editor_inode_visible() {
        let d = tempfile::tempdir().unwrap();
        for name in [
            "notes.md",
            "docs/api/notes.md",
            "src/lib/code.rs",
            "tests/fixtures/data.json",
        ] {
            let root = d.path();
            let target = root.join(name);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(&target, "1\n").unwrap();
            let edit = op(root, name, "@@ -1 +1 @@\n-1\n+2\n", "update");
            let preview = edit.read_patch().unwrap();
            let scratch = target.with_extension("tmp");
            fs::write(&scratch, "3\n").unwrap();
            let editor = File::open(&scratch).unwrap();
            fs::rename(&scratch, &target).unwrap();
            assert!(!edit.supported());
            assert!(edit.policy_request().is_none());
            assert!(edit.prepare().is_err());
            assert!(preview.publish().is_err());
            assert_eq!(
                fs::metadata(&target).unwrap().ino(),
                editor.metadata().unwrap().ino()
            );
            assert_eq!(fs::read_to_string(&target).unwrap(), "3\n");
            assert!(!fs::read_dir(root).unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".council-patch-")));
        }
    }

    #[test]
    fn managed_failed_transfer_preserves_stage_and_reports_cleanup() {
        // Run the real staging code. Inject a failed syscall and race its
        // return, precisely where the former cleanup would unlink by name.
        for attack in ["none", "replace", "symlink", "moved"] {
            let d = tempfile::tempdir().unwrap();
            let root = d.path();
            fs::create_dir(root.join("docs")).unwrap();
            let patch = op(root, "docs/new.md", "reviewed\n", "add")
                .read_patch()
                .unwrap();
            let temp = patch.anonymous().unwrap();
            let unrelated = root.join("unrelated");
            let moved = root.join("moved");
            fs::write(&unrelated, "preserve me").unwrap();
            let prior = fs::metadata(&unrelated).unwrap().ino();
            let mut stage = None;
            let err = patch
                .publish_staged(&temp, |name| {
                    let path = root.join(name.to_str().unwrap());
                    assert_eq!(
                        fs::metadata(&path).unwrap().ino(),
                        temp.metadata().unwrap().ino()
                    );
                    std::thread::scope(|s| {
                        s.spawn(|| {
                            if attack != "none" {
                                fs::rename(&path, &moved).unwrap();
                            }
                            if attack == "replace" {
                                fs::rename(&unrelated, &path).unwrap();
                            } else if attack == "symlink" {
                                symlink(&unrelated, &path).unwrap();
                            }
                        })
                        .join()
                        .unwrap()
                    });
                    stage = Some(path);
                    Err(std::io::Error::from_raw_os_error(libc::EACCES).into())
                })
                .unwrap_err();
            assert!(err.is::<StagingFailure>());
            assert!(err.to_string().contains("Automatic cleanup was unsafe"));
            let stage = stage.unwrap();
            let retained = if attack == "none" { &stage } else { &moved };
            assert_eq!(fs::read_to_string(retained).unwrap(), "reviewed\n");
            let survivor = if attack == "replace" {
                &stage
            } else {
                &unrelated
            };
            assert_eq!(fs::metadata(survivor).unwrap().ino(), prior);
            assert_eq!(fs::read_to_string(survivor).unwrap(), "preserve me");
            if attack == "symlink" {
                assert!(stage.is_symlink());
            }
            if attack == "moved" {
                assert!(!stage.exists());
            }
            assert!(!root.join("docs/new.md").exists());
        }
    }

    #[test]
    fn managed_source_create_and_replay() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let create = op(root, "main.rs", "fn old() {}\n", "add");
        create.prepare().unwrap().publish().unwrap();
        assert!(create.prepare().unwrap().publish().is_err());
        let edit = op(
            root,
            "main.rs",
            "@@ -1 +1 @@\n-fn old() {}\n+fn new() {}\n",
            "update",
        );
        assert!(edit.prepare().is_err());
        assert_eq!(
            fs::read_to_string(root.join("main.rs")).unwrap(),
            "fn old() {}\n"
        );
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    }

    #[test]
    fn managed_nested_preimage_and_concurrent_parent_replacement() {
        for name in [
            "src/lib/code.rs",
            "docs/api/intro.md",
            "tests/fixtures/data.json",
        ] {
            let d = tempfile::tempdir().unwrap();
            let root = d.path().join("root");
            let target = root.join(name);
            let parent = target.parent().unwrap();
            let outside = d.path().join("moved");
            fs::create_dir_all(parent).unwrap();
            fs::write(&target, "1\n").unwrap();
            let edit = op(&root, name, "@@ -1 +1 @@\n-1\n+2\n", "update");
            let patch = edit.read_patch().unwrap();
            assert_eq!(patch.bytes, "2\n");
            patch.current_parent().unwrap();
            std::thread::scope(|s| {
                s.spawn(|| {
                    fs::rename(parent, &outside).unwrap();
                    fs::create_dir(parent).unwrap();
                    fs::write(&target, "1\n").unwrap();
                })
                .join()
                .unwrap()
            });
            assert!(patch.current_parent().is_err());
            assert!(edit.read_patch().is_err());
            assert_eq!(fs::read_to_string(&target).unwrap(), "1\n");
            assert_eq!(
                fs::read_to_string(outside.join(target.file_name().unwrap())).unwrap(),
                "1\n"
            );
        }
    }

    #[test]
    fn managed_nested_fail_closed_and_parent_identity() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("root");
        fs::create_dir_all(root.join("docs")).unwrap();
        let target = root.join("docs/notes.md");
        fs::write(&target, "old\n").unwrap();
        let edit = op(
            &root,
            "docs/notes.md",
            "@@ -1 +1 @@\n-old\n+new\n",
            "update",
        );
        if !landlock::available() {
            assert!(!edit.supported());
            assert!(edit.prepare().is_err());
        }
        let outside = d.path().join("moved");
        std::thread::scope(|s| {
            s.spawn(|| {
                fs::rename(root.join("docs"), &outside).unwrap();
                symlink(&outside, root.join("docs")).unwrap();
            })
            .join()
            .unwrap()
        });
        assert!(beneath(
            &File::open(&root).unwrap(),
            c"docs",
            libc::O_DIRECTORY | libc::O_PATH
        )
        .is_err());
        assert!(edit.prepare().is_err());
        assert!(verify(
            &root,
            &json!([{"path":"docs/a.md","kind":{"type":"add"},"diff":"data"}])
        )
        .is_none());
        assert_eq!(
            fs::read_to_string(outside.join("notes.md")).unwrap(),
            "old\n"
        );
    }

    #[test]
    fn managed_nested_landlock_publication_and_parent_move() {
        if !landlock::available() {
            eprintln!("SKIP nested publication and final rename race: Landlock ABI 2 unavailable");
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("work");
        for name in [
            "docs/api/intro.md",
            "src/lib/code.rs",
            "tests/fixtures/items.json",
        ] {
            let target = root.join(name);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            let create = op(&root, name, "1\n", "add");
            create.prepare().unwrap().publish().unwrap();
            assert!(create.prepare().unwrap().publish().is_err());
            let edit = op(&root, name, "@@ -1 +1 @@\n-1\n+2\n", "update");
            assert!(edit.prepare().is_err());
            assert_eq!(fs::read_to_string(target).unwrap(), "1\n");
        }
        let outside = d.path().join("outside");
        let ready = op(&root, "docs/api/new.md", "new\n", "add")
            .prepare()
            .unwrap();
        let pinned = ready.target().try_clone().unwrap();
        let temp = ready.anonymous().unwrap();
        let err = ready
            .publish_staged(&temp, |stage| {
                std::thread::scope(|s| {
                    s.spawn(|| {
                        fs::rename(root.join("docs"), &outside).unwrap();
                        fs::create_dir_all(root.join("docs/api")).unwrap();
                        fs::write(root.join("docs/api/intro.md"), "replacement\n").unwrap();
                    })
                    .join()
                    .unwrap()
                });
                ready.transfer(stage)
            })
            .unwrap_err();
        assert!(err.is::<StagingFailure>());
        assert!(!outside.join("api/new.md").exists());
        // Exercise the kernel boundary independently of all userspace checks:
        // even with a valid stale parent fd the final syscall must be denied.
        let checkout = File::open(&root).unwrap();
        fs::write(root.join("stage"), "3\n").unwrap();
        landlock::run(&checkout, || {
            for (name, flags) in [
                (c"intro.md", libc::RENAME_EXCHANGE),
                (c"create.md", libc::RENAME_NOREPLACE),
            ] {
                let rc = unsafe {
                    libc::renameat2(
                        checkout.as_raw_fd(),
                        c"stage".as_ptr(),
                        pinned.as_raw_fd(),
                        name.as_ptr(),
                        flags,
                    )
                };
                assert_eq!(rc, -1);
                assert!(matches!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::EACCES | libc::EXDEV)
                ));
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("docs/api/intro.md")).unwrap(),
            "replacement\n"
        );
        assert_eq!(
            fs::read_to_string(outside.join("api/intro.md")).unwrap(),
            "1\n"
        );
        assert!(!outside.join("api/create.md").exists());
    }

    #[test]
    fn managed_markdown_roundtrip_and_no_replay() {
        let d = tempfile::tempdir().unwrap();
        let create = op(d.path(), "notes.md", "# Title\nfirst\n", "add");
        create.prepare().unwrap().publish().unwrap();
        assert!(create.prepare().unwrap().publish().is_err());
        let edit = op(
            d.path(),
            "notes.md",
            "@@ -1,2 +1,3 @@\n # Title\n-first\n+second\n+last\n",
            "update",
        );
        assert!(edit.read_patch().unwrap().publish().is_err());
        assert!(edit.prepare().is_err());
        assert_eq!(
            fs::read_to_string(d.path().join("notes.md")).unwrap(),
            "# Title\nfirst\n"
        );
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn managed_exact_hunks_only() {
        assert_eq!(
            apply("a\nb\nc\n", "@@ -1 +1 @@\n-a\n+A\n@@ -3 +3 @@\n-c\n+C\n").unwrap(),
            "A\nb\nC\n"
        );
        for patch in [
            "@@ -1 +1 @@\n-b\n+B\n",
            "@@ -2 +1 @@\n-b\n+B\n",
            "@@ -1 +1 @@\n-a\n+A\n-extra\n",
            "@@ -1 +1 @@\n-a\n+A\n@@ -1 +1 @@\n-a\n+x\n",
            "--- a\n+++ b\n@@ -1 +1 @@\n-a\n+A\n",
        ] {
            assert!(apply("a\nb\n", patch).is_none());
        }
    }

    #[test]
    fn managed_swap_after_staging_cannot_redirect_bytes() {
        for kind in ["add", "update"] {
            for hard in [true, false] {
                let d = tempfile::tempdir().unwrap();
                let root = d.path().join("work");
                fs::create_dir(&root).unwrap();
                let outside = d.path().join("outside");
                fs::write(&outside, "unchanged\n").unwrap();
                let target = root.join("notes.md");
                let patch = if kind == "update" {
                    fs::write(&target, "old\n").unwrap();
                    "@@ -1 +1 @@\n-old\n+new\n"
                } else {
                    "new\n"
                };
                let ready = op(&root, "notes.md", patch, kind).read_patch().unwrap();
                std::thread::scope(|s| {
                    s.spawn(|| {
                        if kind == "update" {
                            fs::rename(&target, root.join("old")).unwrap();
                        }
                        if hard {
                            fs::hard_link(&outside, &target).unwrap();
                        } else {
                            symlink(&outside, &target).unwrap();
                        }
                    })
                    .join()
                    .unwrap();
                    assert!(ready.publish().is_err());
                });
                assert_eq!(fs::read_to_string(outside).unwrap(), "unchanged\n");
            }
        }
    }

    #[test]
    fn managed_rejects_nonlocal_or_metadata_paths() {
        let d = tempfile::tempdir().unwrap();
        for name in [
            "../escape.md",
            "/etc/escape.md",
            ".git/config.md",
            "AGENTS.md",
            ".claude/p.md",
            ".env.local",
        ] {
            assert!(verify(
                d.path(),
                &json!([{"path":name,"kind":{"type":"add"},"diff":"text"}])
            )
            .is_none());
        }
        for name in [
            "docs/foo.md",
            ".council-tmp/foo.md",
            ".hidden.md",
            "tool.sh",
            "build.rs",
            "credentials.ts",
            "config.json",
            "scripts/install.py",
        ] {
            assert!(op(d.path(), name, "text", "add").prepare().is_err());
        }
    }
}
