//! Local, advisory project discovery for Linux. No subprocesses, network or writes.

use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, VecDeque},
    ffi::CString,
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::Path,
};

const MAX_DEPTH: usize = 6;
const MAX_DIRS: usize = 128;
const MAX_ENTRIES: usize = 4096;
const MAX_INPUTS: usize = 128;
const MAX_PATH: usize = 240;
const MAX_FILE: usize = 256 * 1024;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const HINTS: &str = ".council/optimization.json";

type Labels = BTreeSet<&'static str>;

// Pin the inode without opening a device or waiting on a FIFO. Resolve each
// relative path from the original root, including ancestors that may have
// been swapped since enumeration. Unsupported kernels fail closed.
fn pin(root: Option<&File>, path: &Path) -> io::Result<File> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: open_how consists of integer fields, with zero for unused flags.
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_PATH | libc::O_CLOEXEC) as u64;
    how.resolve = libc::RESOLVE_NO_SYMLINKS;
    let base = if let Some(root) = root {
        how.resolve |= libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV;
        root.as_raw_fd()
    } else {
        how.flags |= libc::O_DIRECTORY as u64;
        libc::AT_FDCWD
    };
    // SAFETY: both pointers live through openat2, which returns a fresh fd on success.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            base,
            path.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: sole owner of the successful openat2 result.
    Ok(unsafe { File::from_raw_fd(fd as _) })
}

// Only reopen our own still-live descriptor, never an untrusted pathname.
fn pinned_path(file: &File) -> String {
    format!("/proc/self/fd/{}", file.as_raw_fd())
}

fn excluded(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "node_modules"
            | "target"
            | "dist"
            | "build"
            | "bin"
            | "obj"
            | "vendor"
            | "venv"
            | "__pycache__"
            | "coverage"
            | "out"
            | "packages-cache"
            | "private"
            | "keys"
            | "certs"
            | "vault"
            | "auth"
    ) || [
        "secret",
        "credential",
        "password",
        "token",
        "api_key",
        "apikey",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

fn visible(parent: &str, name: &str) -> bool {
    match parent {
        ".github" => name == "workflows",
        ".council" => name == "optimization.json",
        ".circleci" => name == "config.yml",
        _ => {
            !name.starts_with('.')
                || (parent.is_empty()
                    && matches!(
                        name,
                        ".github" | ".gitlab-ci.yml" | ".circleci" | ".council" | ".travis.yml"
                    ))
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Manifest,
    Lock,
    Ci,
    Schema,
    Hints,
}

fn kind(path: &str, name: &str) -> Option<Kind> {
    use Kind::*;
    if path == HINTS {
        return Some(Hints);
    }
    if path.starts_with(".github/workflows/") {
        return (name.ends_with(".yml") || name.ends_with(".yaml")).then_some(Ci);
    }
    Some(match name {
        ".gitlab-ci.yml"
        | ".travis.yml"
        | "azure-pipelines.yml"
        | "Jenkinsfile"
        | "bitbucket-pipelines.yml"
            if !path.contains('/') =>
        {
            Ci
        }
        "config.yml" if path == ".circleci/config.yml" => Ci,
        "Cargo.lock" | "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" | "bun.lock"
        | "packages.lock.json" | "go.sum" | "go.work.sum" | "poetry.lock" | "uv.lock"
        | "Pipfile.lock" => Lock,
        "Cargo.toml"
        | "package.json"
        | "tsconfig.json"
        | "pnpm-workspace.yaml"
        | "nx.json"
        | "lerna.json"
        | "turbo.json"
        | "tauri.conf.json"
        | "Directory.Build.props"
        | "Directory.Packages.props"
        | "global.json"
        | "project.godot"
        | "go.mod"
        | "go.work"
        | "pyproject.toml"
        | "requirements.txt"
        | "setup.cfg"
        | "Pipfile"
        | "CMakeLists.txt"
        | "Makefile"
        | "meson.build"
        | "Dockerfile"
        | "Containerfile"
        | "compose.yaml"
        | "compose.yml"
        | "docker-compose.yml"
        | "docker-compose.yaml" => Manifest,
        "openapi.json" | "openapi.yaml" | "openapi.yml" | "schema.prisma" | "buf.yaml"
        | "buf.gen.yaml" | "schema.json" => Schema,
        _ if name.ends_with(".csproj") || name.ends_with(".sln") || name.ends_with(".slnx") => {
            Manifest
        }
        _ if [
            ".proto",
            ".fbs",
            ".graphql",
            ".graphqls",
            ".schema.json",
            ".avsc",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix)) =>
        {
            Schema
        }
        _ => return None,
    })
}

fn source_marker(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1 {
        "rs" => "rust",
        "ts" | "tsx" | "mts" | "cts" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "svelte" => "svelte",
        "cs" => "csharp",
        "gd" => "godot",
        "go" => "go",
        "py" => "python",
        "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" => "native",
        _ => return None,
    })
}

#[derive(Default)]
struct Scan {
    directories: usize,
    entries: usize,
    bytes: usize,
    inputs: Vec<(String, Kind, Vec<u8>)>,
    sources: Labels,
    gaps: Labels,
}

impl Scan {
    fn run(path: &Path) -> Self {
        let mut scan = Self::default();
        if path.as_os_str().len() > libc::PATH_MAX as usize {
            scan.gaps.insert("invalid root");
        } else if let Ok(root) = pin(None, path) {
            scan.walk(&root);
        } else {
            scan.gaps.insert("root unavailable or unsafe");
        }
        scan
    }

    fn walk(&mut self, root: &File) {
        let mut queue = VecDeque::from([String::new()]);
        let mut paths = Vec::new();
        while let Some(parent) = queue.pop_front() {
            self.directories += 1;
            let dir = if parent.is_empty() {
                root.try_clone()
            } else {
                pin(Some(root), Path::new(&parent))
            };
            let Ok(mut entries) = dir.and_then(|d| fs::read_dir(pinned_path(&d))) else {
                self.gaps.insert("directory unavailable");
                continue;
            };
            let mut children = Vec::new();
            // Charge errors and exclusions too. Never collect an unbounded directory.
            while self.entries < MAX_ENTRIES {
                let Some(entry) = entries.next() else { break };
                self.entries += 1;
                let Ok(entry) = entry else {
                    self.gaps.insert("directory entry unavailable");
                    continue;
                };
                let raw = entry.file_name();
                let Some(name) = raw.to_str() else {
                    self.gaps.insert("unsupported name");
                    continue;
                };
                if !visible(&parent, name) || excluded(name) {
                    continue;
                }
                let path = if parent.is_empty() {
                    name.to_owned()
                } else {
                    format!("{parent}/{name}")
                };
                let signal = kind(&path, name);
                let Ok(ft) = entry.file_type() else {
                    self.gaps.insert("file type unavailable");
                    continue;
                };
                if ft.is_symlink() || (!ft.is_file() && !ft.is_dir()) {
                    self.gaps.insert("link or special file skipped");
                } else if ft.is_dir() {
                    if signal.is_some()
                        || name.starts_with('-')
                        || !name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_.-@ ".contains(&b))
                    {
                        self.gaps.insert("unsupported directory");
                    } else if path.len() > MAX_PATH || path.split('/').count() > MAX_DEPTH {
                        self.gaps.insert("path or depth limit");
                    } else if self.directories + queue.len() + children.len() >= MAX_DIRS {
                        self.gaps.insert("directory limit");
                    } else {
                        children.push(path);
                    }
                } else if let Some(kind) = signal {
                    if path.len() > MAX_PATH {
                        self.gaps.insert("path limit");
                    } else if paths.len() >= MAX_INPUTS {
                        self.gaps.insert("input limit");
                    } else {
                        paths.push((path, kind));
                    }
                } else if let Some(stack) = source_marker(name) {
                    self.sources.insert(stack);
                }
            }
            if self.entries == MAX_ENTRIES {
                self.gaps.insert("entry limit");
                break;
            }
            children.sort_unstable();
            queue.extend(children);
        }
        paths.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (path, kind) in paths {
            match self.read(root, Path::new(&path)) {
                Ok(data) => self.inputs.push((path, kind, data)),
                Err(reason) => {
                    self.gaps.insert(reason);
                }
            }
        }
    }

    fn read(&mut self, root: &File, path: &Path) -> Result<Vec<u8>, &'static str> {
        let unavailable = "input unavailable or unsafe";
        let pin = pin(Some(root), path).map_err(|_| unavailable)?;
        let meta = pin.metadata().map_err(|_| unavailable)?;
        if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o111 != 0 {
            return Err(unavailable);
        }
        if meta.len() > MAX_FILE as u64 {
            return Err("file size limit");
        }
        let len = meta.len() as usize;
        if len > MAX_BYTES - self.bytes {
            return Err("byte limit");
        }
        let file = File::open(pinned_path(&pin)).map_err(|_| unavailable)?;
        let mut data = Vec::with_capacity(len);
        let result = (&file).take(len as u64).read_to_end(&mut data);
        self.bytes += data.len();
        result.map_err(|_| unavailable)?;
        let after = file.metadata().map_err(|_| unavailable)?;
        if data.len() != len
            || meta.len() != after.len()
            || (meta.ctime(), meta.ctime_nsec()) != (after.ctime(), after.ctime_nsec())
        {
            return Err("input changed during discovery");
        }
        Ok(data)
    }

    fn fingerprint(&self, ci: bool) -> String {
        let mut hash = Sha256::new();
        for (path, kind, data) in &self.inputs {
            if (*kind == Kind::Ci) == ci {
                for field in [path.as_bytes(), data] {
                    hash.update((field.len() as u64).to_le_bytes());
                    hash.update(field);
                }
            }
        }
        format!("{:x}", hash.finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::{symlink, DirBuilderExt, PermissionsExt},
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let id = ID.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(format!(
                "/dev/shm/council-discovery-{}-{id}",
                std::process::id()
            ));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }

        fn put(&self, file: &str, data: impl AsRef<[u8]>) {
            let path = self.0.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn hash_is_order_independent_and_tracks_content_and_relative_path() {
        let a = Fixture::new();
        let b = Fixture::new();
        let workflow = ".github/workflows/check.yml";
        a.put("app/Cargo.toml", "a");
        a.put(workflow, "b");
        b.put(workflow, "b");
        b.put("app/Cargo.toml", "a");
        b.put("app/main.rs", "not read");
        let first = Scan::run(&a.0);
        assert!(first.gaps.is_empty(), "{:?}", first.gaps);
        assert_eq!(first.bytes, 2);
        let same = Scan::run(&b.0);
        assert_eq!(first.fingerprint(false), same.fingerprint(false));
        assert_eq!(first.fingerprint(true), same.fingerprint(true));
        b.put(workflow, "c");
        let ci = Scan::run(&b.0);
        assert_ne!(first.fingerprint(true), ci.fingerprint(true));
        assert_eq!(first.fingerprint(false), ci.fingerprint(false));
        fs::rename(b.0.join("app"), b.0.join("other")).unwrap();
        assert_ne!(first.fingerprint(false), Scan::run(&b.0).fingerprint(false));
    }

    #[test]
    fn no_follow_even_for_root_ancestors_and_special_inputs() {
        let f = Fixture::new();
        let other = Fixture::new();
        other.put("nested/Cargo.toml", "private");
        symlink(&other.0, f.0.join("link")).unwrap();
        symlink(other.0.join("nested/Cargo.toml"), f.0.join("package.json")).unwrap();
        fs::hard_link(other.0.join("nested/Cargo.toml"), f.0.join("Cargo.toml")).unwrap();
        f.put("Makefile", "do not read");
        fs::set_permissions(f.0.join("Makefile"), fs::Permissions::from_mode(0o700)).unwrap();
        let fifo = CString::new(f.0.join("go.mod").as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-terminated path in this test's private directory.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        for path in [
            f.0.clone(),
            f.0.join("link"),
            f.0.join("link/nested"),
            f.0.join("missing"),
        ] {
            let scan = Scan::run(&path);
            assert!(!scan.gaps.is_empty());
            assert!(scan.inputs.is_empty());
            assert_eq!(scan.bytes, 0);
        }
        let root = pin(None, &f.0).unwrap();
        for path in [
            "link/nested/Cargo.toml",
            "package.json",
            "go.mod",
            "../Cargo.toml",
        ] {
            assert!(Scan::default().read(&root, Path::new(path)).is_err());
        }
    }

    #[test]
    fn budget_counts_ignored_entries_and_caps_file_reads() {
        let f = Fixture::new();
        f.put("Cargo.lock", vec![0; MAX_FILE + 1]);
        f.put("a/b/c/d/e/f/g/go.mod", "deep");
        for i in 0..=MAX_BYTES / MAX_FILE {
            f.put(&format!("{i}.proto"), vec![0; MAX_FILE]);
        }
        let scan = Scan::run(&f.0);
        assert_eq!(scan.bytes, MAX_BYTES);
        assert!(scan.gaps.contains("byte limit"));
        assert!(scan.gaps.contains("file size limit"));
        assert!(scan.gaps.contains("path or depth limit"));
        let wide = Fixture::new();
        for i in 0..=MAX_ENTRIES {
            wide.put(&format!(".{i}"), "");
        }
        let scan = Scan::run(&wide.0);
        assert_eq!(scan.entries, MAX_ENTRIES);
        assert!(scan.gaps.contains("entry limit"));
    }
}
