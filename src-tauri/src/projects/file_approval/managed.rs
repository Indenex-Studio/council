//! Direct children of a pinned checkout only. No pathname is ever opened for
//! writing. All bytes are written to an anonymous inode before publication.
use super::{Action, Identity, VerifiedOperation};
use anyhow::{ensure, Context, Result};
use std::ffi::{CStr, CString};
use std::fs::{File, Permissions};
use std::io::{Read, Write};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{FileExt, MetadataExt, PermissionsExt},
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
    // SAFETY: one component, no symlinks, magic links, or mount crossings.
    #[repr(C)]
    struct How {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    let how = How {
        flags: (libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC) as u64,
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

pub(crate) struct Prepared {
    dir: File,
    name: CString,
    bytes: String,
    mode: u32,
    original: Option<(File, Identity, String)>,
}

impl VerifiedOperation {
    pub(crate) fn supported(&self) -> bool {
        let [c] = self.changes.as_slice() else {
            return false;
        };
        !c.scratch
            && c.path.parent() == Some(self.root.as_path())
            && c.path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| !s.starts_with('.'))
            && matches!(
                c.path.extension().and_then(|s| s.to_str()),
                Some("md" | "txt" | "rst")
            )
    }

    pub(crate) fn prepare(&self) -> Result<Prepared> {
        ensure!(self.supported(), "unsupported target");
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
        let dir = directory(&self.root, &ids[index])?;
        let name = CString::new(change.path.file_name().context("missing name")?.as_bytes())?;
        let (bytes, mode, original) = match change.action {
            Action::Create => (change.diff.clone(), 0o600, None),
            Action::Edit => {
                let file = leaf(&dir, &name)?;
                let expected = &ids[index + 1];
                let mode = check(&file, expected)?;
                let mut base = String::new();
                (&file).take(LIMIT as u64 + 1).read_to_string(&mut base)?;
                ensure!(base.len() <= LIMIT, "oversize");
                check(&file, expected)?;
                (
                    apply(&base, &change.diff).context("patch mismatch")?,
                    mode,
                    Some((file, expected.clone(), base)),
                )
            }
        };
        Ok(Prepared {
            dir,
            name,
            bytes,
            mode,
            original,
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

    pub(crate) fn publish(self) -> Result<()> {
        self.publish_at_exchange(|| {})
    }

    fn publish_at_exchange(self, before_exchange: impl FnOnce()) -> Result<()> {
        let dir = &self.dir;
        let bytes = &self.bytes;
        let mode = self.mode;
        // SAFETY: O_TMPFILE creates an unnamed regular file in this filesystem.
        let mut temp = fd(unsafe {
            libc::openat(
                dir.as_raw_fd(),
                c".".as_ptr(),
                libc::O_RDWR | libc::O_TMPFILE | libc::O_CLOEXEC,
                0o600u32,
            )
        })?;
        temp.write_all(bytes.as_bytes())?;
        temp.set_permissions(Permissions::from_mode(mode))?;
        let Some((original, expected, base)) = &self.original else {
            return self.link(&temp, &self.name);
        };
        check(original, expected)?;
        check(&leaf(&self.dir, &self.name)?, expected)?;
        let stage = CString::new(format!(".council-patch-{}", uuid::Uuid::new_v4()))?;
        self.link(&temp, &stage)?;
        let dir = self.dir.as_raw_fd();
        // SAFETY: both names are single components of the same pinned directory.
        // Exchange never follows a substituted link or discards a racing target.
        let exchange = || unsafe {
            libc::renameat2(
                dir,
                stage.as_ptr(),
                dir,
                self.name.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        };
        let same = |name: &CStr, f: &File| -> bool {
            let Ok(a) = leaf(&self.dir, name).and_then(|x| Ok(x.metadata()?)) else {
                return false;
            };
            let Ok(b) = f.metadata() else { return false };
            (a.dev(), a.ino()) == (b.dev(), b.ino())
        };
        let remove = |f: &File| {
            if same(&stage, f) {
                unsafe {
                    libc::unlinkat(dir, stage.as_ptr(), 0);
                }
            }
        };
        before_exchange();
        if exchange() != 0 {
            remove(&temp);
            anyhow::bail!("exchange failed");
        }
        // An exchange changes ctime. Compare both still-open inodes and their
        // exact bytes before discarding the displaced entry. Never follow a link.
        let unchanged = |file: &File, text: &str| {
            let Ok(m) = file.metadata() else { return false };
            if m.len() != text.len() as u64 || m.nlink() != 1 || m.mode() & 0o7777 != mode {
                return false;
            }
            let mut bytes = vec![0; text.len()];
            file.read_exact_at(&mut bytes, 0).is_ok() && bytes == text.as_bytes()
        };
        let old_here = same(&stage, original);
        let new_here = same(&self.name, &temp);
        if !old_here || !new_here || !unchanged(original, base) || !unchanged(&temp, bytes) {
            if (old_here || new_here) && exchange() == 0 {
                remove(&temp);
            }
            anyhow::bail!("concurrent replacement");
        }
        remove(original);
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
        edit.prepare().unwrap().publish().unwrap();
        assert!(edit.prepare().is_err());
        assert_eq!(
            fs::read_to_string(d.path().join("notes.md")).unwrap(),
            "# Title\nsecond\nlast\n"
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
                let ready = op(&root, "notes.md", patch, kind).prepare().unwrap();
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
    fn managed_substitution_at_exchange_preserves_racing_entries() {
        for attack in ["symlink", "hardlink", "modify", "stage"] {
            let d = tempfile::tempdir().unwrap();
            let root = d.path().join("work");
            fs::create_dir(&root).unwrap();
            let outside = d.path().join("outside");
            fs::write(&outside, "unchanged\n").unwrap();
            let target = root.join("notes.md");
            fs::write(&target, "old\n").unwrap();
            let ready = op(
                &root,
                "notes.md",
                "--- original\n+++ modified\n@@ -1 +1 @@\n-old\n+new\n",
                "update",
            )
            .prepare()
            .unwrap();
            let result = ready.publish_at_exchange(|| {
                std::thread::scope(|scope| {
                    scope
                        .spawn(|| {
                            if attack == "modify" {
                                fs::write(&target, "racing change\n").unwrap();
                            } else if attack == "stage" {
                                let temp = fs::read_dir(&root)
                                    .unwrap()
                                    .flatten()
                                    .find(|e| {
                                        e.file_name()
                                            .to_string_lossy()
                                            .starts_with(".council-patch-")
                                    })
                                    .unwrap()
                                    .path();
                                fs::remove_file(&temp).unwrap();
                                symlink(&outside, &temp).unwrap();
                            } else {
                                fs::rename(&target, root.join("prior")).unwrap();
                                if attack == "symlink" {
                                    symlink(&outside, &target).unwrap();
                                } else {
                                    fs::hard_link(&outside, &target).unwrap();
                                }
                            }
                        })
                        .join()
                        .unwrap();
                })
            });
            assert!(result.is_err());
            assert_eq!(fs::read_to_string(&outside).unwrap(), "unchanged\n");
            assert_eq!(
                fs::read_to_string(&target).unwrap(),
                match attack {
                    "modify" => "racing change\n",
                    "stage" => "old\n",
                    _ => "unchanged\n",
                }
            );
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
        ] {
            assert!(op(d.path(), name, "text", "add").prepare().is_err());
        }
    }
}
