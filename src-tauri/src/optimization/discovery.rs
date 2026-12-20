//! Local, advisory project discovery for Linux. No subprocesses, network or writes.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::CString,
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::Path,
};

const VERSION: u64 = 1;
/// Bump when detection or recommendations change, independently of the profile format.
pub const CATALOG_VERSION: u64 = 2;
const MAX_DEPTH: usize = 6;
const MAX_DIRS: usize = 128;
const MAX_ENTRIES: usize = 4096;
const MAX_INPUTS: usize = 128;
const MAX_PATH: usize = 240;
const MAX_FILE: usize = 256 * 1024;
const MAX_HINT_BYTES: usize = 8192;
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
    )
}

fn sensitive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "private" | "keys" | "certs" | "vault" | "token" | "tokens"
    ) || [
        "secret",
        "credential",
        "password",
        "access_token",
        "api_token",
        "api_key",
        "apikey",
        "ghp_",
        "github_pat_",
        "sk-proj-",
        "glpat-",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

fn visible(parent: &str, name: &str) -> bool {
    match parent {
        ".github" => name == "workflows",
        ".circleci" => name == "config.yml",
        _ => {
            !name.starts_with('.')
                || (parent.is_empty()
                    && matches!(
                        name,
                        ".github" | ".gitlab-ci.yml" | ".circleci" | ".travis.yml"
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
        if path.as_os_str().len() > libc::PATH_MAX as usize
            || path.iter().any(|part| {
                matches!(
                    part.to_str(),
                    Some(".claude" | ".codex" | ".git" | ".ssh" | ".aws" | ".gnupg")
                )
            })
        {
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
                if sensitive(name) {
                    if signal.is_some() || ft.is_dir() {
                        self.gaps.insert("private input skipped");
                    }
                    continue;
                }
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
                    if [
                        ".pb.go",
                        ".g.cs",
                        ".generated.ts",
                        ".generated.rs",
                        "_pb2.py",
                    ]
                    .iter()
                    .any(|suffix| name.ends_with(suffix))
                    {
                        self.sources.insert("generated-schemas");
                    }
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
        // A direct, optional probe last keeps the hints tree out of the walk.
        // It can consume only unused input and byte budgets.
        paths.push((HINTS.to_owned(), Kind::Hints));
        for (path, kind) in paths {
            let file = match pin(Some(root), Path::new(&path)) {
                Ok(file) => file,
                Err(e) if kind == Kind::Hints && e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => {
                    self.gaps.insert("input unavailable or unsafe");
                    continue;
                }
            };
            if self.inputs.len() >= MAX_INPUTS {
                self.gaps.insert("input limit");
                break;
            }
            match self.read(file, kind) {
                Ok(data) => self.inputs.push((path, kind, data)),
                Err(reason) => {
                    self.gaps.insert(reason);
                }
            }
        }
    }

    fn read(&mut self, pin: File, kind: Kind) -> Result<Vec<u8>, &'static str> {
        let unavailable = "input unavailable or unsafe";
        let meta = pin.metadata().map_err(|_| unavailable)?;
        if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o111 != 0 {
            return Err(unavailable);
        }
        if kind == Kind::Hints && meta.len() > MAX_HINT_BYTES as u64 {
            return Err("project hints size limit");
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

// Resolve only lexical references between roots already in the scan. Never
// open, follow or report a path taken from a manifest.
fn local_reference(dir: &str, line: &str, dotnet: bool) -> Option<String> {
    let rhs = if dotnet {
        line.split_once("<ProjectReference")?
            .1
            .split_once("Include")?
            .1
    } else {
        line.split_once('{')?.1.split_once("path")?.1
    };
    let value = rhs.trim_start().strip_prefix('=')?.trim_start();
    let quote = value.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let raw = value[1..].split_once(quote)?.0;
    if raw.len() > MAX_PATH {
        return None;
    }
    let path = raw.replace('\\', "/");
    let path = if dotnet {
        if !path.ends_with(".csproj") {
            return None;
        }
        path.rsplit_once('/').map_or(".", |(parent, _)| parent)
    } else {
        &path
    };
    let mut parts: Vec<_> = dir.split('/').filter(|s| *s != ".").collect();
    for part in path.split('/') {
        match part {
            "" => return None,
            "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    })
}

type Recipe = (String, Vec<&'static str>);

#[derive(Default)]
struct Profile {
    stack: Labels,
    frameworks: Labels,
    requirements: Labels,
    caches: Labels,
    unknowns: Labels,
    gaps: Labels,
    reasons: Labels,
    builds: BTreeSet<Recipe>,
    checks: BTreeSet<Recipe>,
    roots: BTreeSet<String>,
    nodes: BTreeMap<String, Value>,
    edges: BTreeSet<(String, String)>,
}

impl Profile {
    fn inspect(&mut self, path: &str, kind: Kind, data: &[u8]) {
        let (dir, name) = path.rsplit_once('/').unwrap_or((".", path));
        match kind {
            Kind::Hints => return self.hints(data),
            Kind::Ci => {
                self.reasons
                    .insert("CI configuration found, jobs not evaluated");
                self.requirements.insert("ci");
                return;
            }
            Kind::Lock => {
                self.reasons
                    .insert("lockfiles contribute to cache invalidation");
                return;
            }
            Kind::Schema => {
                self.stack.insert("generated-schemas");
                self.requirements.insert("schema");
                self.reasons
                    .insert("schema changes can affect generated consumers across roots");
                return;
            }
            Kind::Manifest => {}
        }

        let mut build = |args: &[&'static str]| {
            self.builds.insert((dir.to_owned(), args.to_vec()));
        };
        let mut check = |args: &[&'static str]| {
            self.checks.insert((dir.to_owned(), args.to_vec()));
        };
        let mut stack = |label| {
            self.stack.insert(label);
        };
        let mut cache = |label| {
            self.caches.insert(label);
        };
        match name {
            "Cargo.toml" => {
                stack("rust");
                cache("cargo registry");
                build(&["cargo", "build"]);
                check(&["cargo", "check"]);
                check(&["cargo", "test"]);
                if data
                    .split(|&c| c == b'\n')
                    .any(|line| line.trim_ascii() == b"[workspace]")
                {
                    stack("monorepo");
                }
            }
            "package.json" => {
                stack("javascript");
                match serde_json::from_slice::<Value>(data) {
                    Ok(pkg) if pkg.is_object() => {
                        self.nodes.insert(dir.to_owned(), pkg);
                    }
                    _ => {
                        self.gaps.insert("invalid package.json");
                    }
                }
            }
            "tsconfig.json" => {
                stack("typescript");
                return;
            }
            "tauri.conf.json" => {
                stack("tauri");
                return;
            }
            "pnpm-workspace.yaml" | "nx.json" | "turbo.json" | "lerna.json" | "go.work" => {
                stack("monorepo");
                if name == "go.work" {
                    stack("go");
                }
                return;
            }
            "Directory.Build.props" | "Directory.Packages.props" | "global.json" => {
                stack("dotnet");
                return;
            }
            "project.godot" => {
                stack("godot");
                check(&["godot", "--headless", "--import"]);
                self.unknowns.insert("Godot export presets and test runner");
            }
            "go.mod" => {
                stack("go");
                cache("go module cache");
                build(&["go", "build", "./..."]);
                check(&["go", "test", "./..."]);
            }
            "pyproject.toml" | "requirements.txt" | "setup.cfg" | "Pipfile" => {
                stack("python");
                cache("python wheels");
                if name == "pyproject.toml" {
                    build(&["python", "-m", "build"]);
                }
                check(&["python", "-m", "pytest"]);
                self.unknowns.insert("Python build backend and test runner");
            }
            "CMakeLists.txt" => {
                stack("native");
                cache("compiler cache");
                build(&["cmake", "--build", "build"]);
                check(&["ctest", "--test-dir", "build"]);
                self.unknowns.insert("CMake build directory and generator");
            }
            "meson.build" => {
                stack("native");
                cache("compiler cache");
                build(&["meson", "compile", "-C", "build"]);
                check(&["meson", "test", "-C", "build"]);
            }
            "Makefile" => {
                stack("make");
                build(&["make"]);
                self.unknowns.insert("Make targets");
            }
            "Dockerfile" | "Containerfile" => {
                stack("containers");
                cache("container layers");
                if name == "Dockerfile" {
                    build(&["docker", "build", "."]);
                } else {
                    build(&["podman", "build", "."]);
                }
                self.unknowns
                    .insert("container context and build arguments");
            }
            "compose.yaml" | "compose.yml" | "docker-compose.yml" | "docker-compose.yaml" => {
                stack("containers");
                check(&["docker", "compose", "config", "--quiet"]);
            }
            _ if name.ends_with(".csproj") || name.ends_with(".sln") || name.ends_with(".slnx") => {
                stack("dotnet");
                if name.ends_with(".csproj") {
                    stack("csharp");
                }
                cache("NuGet packages");
                build(&["dotnet", "build"]);
                check(&["dotnet", "test"]);
            }
            _ => return,
        }
        self.roots.insert(dir.to_owned());
    }

    // Only allow fixed labels. Hints cannot supply argv, remove detected
    // requirements, narrow impact or assert that any validation has passed.
    fn hints(&mut self, data: &[u8]) {
        let Ok(Value::Object(hints)) = serde_json::from_slice::<Value>(data) else {
            self.gaps.insert("malformed project hints");
            return;
        };
        if hints.get("version").and_then(Value::as_u64) != Some(1) {
            self.gaps.insert("unsupported project hints version");
            return;
        }
        self.reasons.insert("version 1 additive project hints");
        for (key, values) in &hints {
            let (target, allowed): (_, &[&'static str]) = match key.as_str() {
                "version" => continue,
                "stack" => (
                    &mut self.stack,
                    &[
                        "rust",
                        "typescript",
                        "javascript",
                        "svelte",
                        "tauri",
                        "astro",
                        "dotnet",
                        "csharp",
                        "godot",
                        "go",
                        "python",
                        "native",
                        "containers",
                        "make",
                        "generated-schemas",
                        "monorepo",
                    ],
                ),
                "requirements" => (
                    &mut self.requirements,
                    &[
                        "build",
                        "check",
                        "test",
                        "lint",
                        "format",
                        "typecheck",
                        "integration",
                        "security",
                        "ci",
                        "schema",
                        "full",
                    ],
                ),
                _ => {
                    self.unknowns.insert("unrecognized project hint");
                    continue;
                }
            };
            let Some(values) = values.as_array() else {
                self.gaps.insert("invalid project hint");
                continue;
            };
            for value in values {
                if let Some(&label) = allowed.iter().find(|&&s| value == s) {
                    target.insert(label);
                } else {
                    self.gaps.insert("invalid project hint");
                }
            }
        }
    }

    fn local_edges(&mut self, scan: &Scan) {
        for (path, _, bytes) in &scan.inputs {
            let (dir, name) = path.rsplit_once('/').unwrap_or((".", path));
            let dotnet = name.ends_with(".csproj");
            if !dotnet && name != "Cargo.toml" {
                continue;
            }
            let Ok(text) = std::str::from_utf8(bytes) else {
                self.unknowns.insert("unsupported manifest encoding");
                continue;
            };
            for line in text.lines() {
                if let Some(target) = local_reference(dir, line, dotnet) {
                    if target != dir && self.roots.contains(&target) {
                        if self.edges.len() >= MAX_INPUTS {
                            self.unknowns.insert("dependency edge limit");
                            return;
                        }
                        self.edges.insert((dir.to_owned(), target));
                    }
                }
            }
        }
    }

    fn javascript(&mut self, scan: &Scan, catalog: u64) {
        let locks: BTreeMap<_, _> = scan
            .inputs
            .iter()
            .filter_map(|(path, _, _)| {
                let (dir, name) = path.rsplit_once('/').unwrap_or((".", path));
                let manager = match name {
                    "pnpm-lock.yaml" => "pnpm",
                    "package-lock.json" => "npm",
                    "bun.lock" => "bun",
                    "yarn.lock" => "yarn",
                    _ => return None,
                };
                Some((dir, manager))
            })
            .collect();
        for (dir, pkg) in &self.nodes {
            if pkg.get("workspaces").is_some() {
                self.stack.insert("monorepo");
            }
            for section in [
                "dependencies",
                "devDependencies",
                "optionalDependencies",
                "peerDependencies",
            ] {
                let Some(deps) = pkg[section].as_object() else {
                    continue;
                };
                if deps.contains_key("typescript") {
                    self.stack.insert("typescript");
                }
                for (since, dep, framework) in [
                    (1, "svelte", "svelte"),
                    (1, "@tauri-apps/api", "tauri"),
                    (2, "astro", "astro"),
                ] {
                    if since <= catalog && deps.contains_key(dep) {
                        self.stack.insert(framework);
                        self.frameworks.insert(framework);
                        if framework == "astro" && !pkg["scripts"]["build"].is_string() {
                            self.builds.insert((dir.clone(), vec!["astro", "build"]));
                        }
                    }
                }
                for (target, manifest) in &self.nodes {
                    if dir != target
                        && manifest["name"]
                            .as_str()
                            .is_some_and(|name| deps.contains_key(name))
                    {
                        if self.edges.len() < MAX_INPUTS {
                            self.edges.insert((dir.clone(), target.clone()));
                        } else {
                            self.unknowns.insert("dependency edge limit");
                        }
                    }
                }
            }

            let declared = pkg["packageManager"]
                .as_str()
                .and_then(|s| s.split_once('@'))
                .map(|v| v.0);
            let manager = match declared {
                Some("pnpm") => "pnpm",
                Some("yarn") => "yarn",
                Some("bun") => "bun",
                Some("npm") => "npm",
                _ => Path::new(dir)
                    .ancestors()
                    .find_map(|p| {
                        let key = if p.as_os_str().is_empty() {
                            "."
                        } else {
                            p.to_str()?
                        };
                        locks.get(key).copied()
                    })
                    .unwrap_or_else(|| {
                        self.unknowns
                            .insert("JavaScript package manager assumed npm");
                        "npm"
                    }),
            };
            self.caches.insert(manager);
            // Never copy script bodies or arbitrary keys to the profile.
            for script in ["build", "check", "test", "lint", "typecheck"] {
                if pkg["scripts"][script].is_string() {
                    let target = if script == "build" {
                        &mut self.builds
                    } else {
                        &mut self.checks
                    };
                    target.insert((dir.clone(), vec![manager, "run", script]));
                }
            }
        }
    }
}

fn recipes(items: BTreeSet<Recipe>) -> Vec<Value> {
    items
        .into_iter()
        .map(|(cwd, argv)| json!({"cwd":cwd,"argv":argv}))
        .collect()
}

/// Read bounded local evidence and return a versioned JSON profile. Suggestions
/// in `suggestions.{build,check}` are fixed argv with relative working directories.
/// They grant no execution or cache reuse rights. The fingerprint covers input
/// paths and bytes plus source languages. It is unsuitable as a build cache key.
/// `complete` covers the bounded scan only. Dependency edges are heuristic and
/// impact always retains full validation. Requires Linux openat2 and procfs.
/// Root-only `.council/optimization.json` may add known labels, e.g.
/// `{"version":1,"stack":["python"],"requirements":["integration"]}`.
pub fn discover(root: &Path) -> Value {
    discover_with_catalog(root, CATALOG_VERSION)
}

fn discover_with_catalog(root: &Path, catalog: u64) -> Value {
    let mut scan = Scan::run(root);
    let mut profile = Profile::default();
    profile.requirements.insert("full");
    profile.stack.extend(&scan.sources);
    if !scan.sources.is_empty() {
        profile
            .reasons
            .insert("source extensions observed without reading source");
    }
    for (path, kind, data) in &scan.inputs {
        profile.inspect(path, *kind, data);
    }
    profile.javascript(&scan, catalog);
    if profile.frameworks.is_empty() && !profile.nodes.is_empty() {
        profile.frameworks.insert("unknown");
    }
    profile.local_edges(&scan);
    if !profile.edges.is_empty() {
        profile
            .reasons
            .insert("local package names or project references match discovered roots");
    }
    if scan.sources.contains("generated-schemas") {
        profile.requirements.insert("schema");
        profile.reasons.insert("generated source filename");
    }
    if profile.roots.len() > 1 {
        profile.stack.insert("monorepo");
        profile.reasons.insert("multiple project roots");
    }
    if profile.roots.is_empty() {
        profile.unknowns.insert("no recognized build root");
    } else {
        profile
            .reasons
            .insert("build roots inferred from manifests");
    }
    if profile.stack.is_empty() {
        profile.stack.insert("unknown");
    }
    if !profile.builds.is_empty() {
        profile.requirements.insert("build");
    }
    if !profile.checks.is_empty() {
        profile.requirements.insert("check");
    }
    scan.gaps.append(&mut profile.gaps);
    profile.unknowns.extend(&scan.gaps);
    profile
        .unknowns
        .insert("transitive, dynamic and cross-language dependencies");
    profile
        .reasons
        .insert("partial dependency evidence requires full project validation");
    let manifests = scan.fingerprint(false);
    let ci = scan.fingerprint(true);
    let mut hash = Sha256::new();
    hash.update(&manifests);
    hash.update(&ci);
    for source in &scan.sources {
        hash.update(source);
        hash.update([0]);
    }
    let edges: Vec<_> = profile
        .edges
        .iter()
        .map(|(from, to)| json!({"from":from,"to":to}))
        .collect();
    json!({
        "version": VERSION, "catalog_version": catalog,
        "javascript_frameworks": profile.frameworks,
        "fingerprint": format!("{:x}",hash.finalize()),
        "manifest_fingerprint": manifests, "ci_fingerprint": ci,
        "complete": scan.gaps.is_empty(),
        "stack": profile.stack, "source_signals":scan.sources, "requirements": profile.requirements,
        "suggestions": {"build": recipes(profile.builds), "check": recipes(profile.checks)},
        "cache_hints": profile.caches,
        "dependencies": {"roots": profile.roots, "possible_local_edges": edges, "complete": false},
        "impact": {"scope": "full_project", "reason": "dependency coverage unproven"},
        "limits": {
            "depth": MAX_DEPTH, "directories": MAX_DIRS, "entries": MAX_ENTRIES,
            "inputs": MAX_INPUTS, "dependency_edges": MAX_INPUTS, "path_bytes": MAX_PATH,
            "file_bytes": MAX_FILE, "hint_bytes": MAX_HINT_BYTES, "bytes": MAX_BYTES
        },
        "usage": {
            "directories": scan.directories, "entries": scan.entries,
            "inputs": scan.inputs.len(), "bytes": scan.bytes
        },
        "gaps": scan.gaps, "unknowns": profile.unknowns, "reasons": profile.reasons
    })
}

/// Use `Catalog` for active, available projects on a catalog pass. Use
/// `Active(None)` for a fresh input check regardless of catalog age. On
/// `discover`, return the result via `Active(Some(&profile))`.
#[derive(Clone, Copy)]
pub enum Refresh<'a> {
    Inactive,
    Offline,
    Catalog,
    Active(Option<&'a Value>),
    Rollback,
}

#[derive(Clone, Copy, PartialEq)]
struct Identity<'a> {
    version: u64,
    catalog: u64,
    digest: &'a str,
}

impl Identity<'_> {
    fn newer(self) -> bool {
        self.version > VERSION || self.catalog > CATALOG_VERSION
    }

    fn current(self) -> bool {
        self.version == VERSION && self.catalog == CATALOG_VERSION
    }
}

fn identity(profile: &Value) -> Option<Identity<'_>> {
    let version = profile["version"].as_u64()?;
    // The initial catalog predates the explicit catalog field.
    let catalog = match profile.get("catalog_version") {
        None => 1,
        Some(value) => value.as_u64()?,
    };
    let digest = profile["fingerprint"].as_str()?;
    (digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())).then_some(Identity {
        version,
        catalog,
        digest,
    })
}

/// Pure, per-project refresh decision. Start with null or an object and persist
/// the returned `state` atomically on adopt, refresh or rollback. Resume by
/// passing that state back. Only `profile`, `previous` and `held` are managed.
/// User `overrides` and other caller fields stay separate and unchanged.
/// Rollback holds the rejected format, catalog and fingerprint together.
pub fn refresh_decision(saved: &Value, event: Refresh<'_>) -> Value {
    let mut result = decide(saved, event);
    if result.get("state").is_none() {
        result["state"] = saved.clone();
    }
    result
}

// Leave state out of unchanged decisions so a catalog pass doesn't copy profiles.
fn decide(saved: &Value, event: Refresh<'_>) -> Value {
    let keep = |action: &str, reason: &str| json!({"action":action, "reason":reason});
    if !saved.is_null() && !saved.is_object() {
        return keep("defer", "invalid saved state");
    }
    let current = &saved["profile"];
    let old = identity(current);
    if !current.is_null() && old.is_none() {
        return keep("defer", "invalid saved profile");
    }
    if old.is_some_and(Identity::newer) {
        return keep("defer", "newer saved version");
    }

    let held = identity(&saved["held"]);
    let candidate = match event {
        Refresh::Inactive => return keep("defer", "inactive"),
        Refresh::Offline => return keep("defer", "offline"),
        Refresh::Catalog if held.is_some_and(Identity::current) => {
            return keep("unchanged", "rollback hold");
        }
        Refresh::Catalog if old.is_some_and(Identity::current) => {
            return keep("unchanged", "catalog current");
        }
        Refresh::Catalog => return keep("discover", "missing or outdated profile"),
        Refresh::Active(None) => return keep("discover", "active and available"),
        Refresh::Active(Some(profile)) => profile,
        Refresh::Rollback => {
            let (Some(key), Some(previous)) = (old, saved.get("previous")) else {
                return keep("unchanged", "no rollback checkpoint");
            };
            if !previous.is_null() && !identity(previous).is_some_and(|id| !id.newer()) {
                return keep("defer", "invalid rollback checkpoint");
            }
            let mut state = saved.clone();
            state["held"] = json!({"version":key.version, "catalog_version":key.catalog, "fingerprint":key.digest});
            if let Some(fields) = state.as_object_mut() {
                let restored = fields.remove("previous").unwrap_or_default();
                fields.insert("profile".into(), restored);
            }
            return json!({"action":"rollback","reason":"restore checkpoint","state":state});
        }
    };
    let Some(key) = identity(candidate) else {
        return keep("defer", "invalid discovery result");
    };
    if !key.current() {
        return keep("defer", "unsupported discovery version");
    }
    if candidate["complete"] != true {
        return keep("defer", "incomplete discovery");
    }
    if held == Some(key) {
        return keep("unchanged", "rollback hold");
    }
    if old == Some(key) {
        return keep("unchanged", "same versions and fingerprint");
    }
    let (action, reason) = match old {
        None => ("adopt", "first discovery"),
        Some(id) if id.version != VERSION => ("refresh", "version changed"),
        Some(id) if id.catalog != CATALOG_VERSION => ("refresh", "catalog changed"),
        _ => ("refresh", "fingerprint changed"),
    };
    let mut state = saved.clone();
    state["previous"] = state["profile"].take();
    state["profile"] = candidate.clone();
    state["held"] = Value::Null;
    json!({"action":action,"reason":reason,"state":state})
}

const MAX_REFRESH_PAGE: usize = 16;

/// Pure rollout over a stable, caller-ordered project list. Start with a null
/// cursor. Visit at most min(limit, 16) rows, including deferred and unchanged
/// ones. A new catalog or format restarts the pass. Only writes include `state`.
/// Finish requested discoveries against the latest saved state before committing
/// the page and its `next` cursor together. Null `next` ends the pass. Revisit
/// deferred rows on activation or the next pass. Restart if list order changes.
pub fn refresh_page(rows: &[(&Value, Refresh<'_>)], cursor: &Value, limit: usize) -> Value {
    let start = if cursor["version"] == VERSION && cursor["catalog_version"] == CATALOG_VERSION {
        cursor["offset"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
    } else {
        0
    }
    .min(rows.len());
    let end = start
        .saturating_add(limit.min(MAX_REFRESH_PAGE))
        .min(rows.len());
    let mut decisions = Vec::with_capacity(end - start);
    for (i, &(saved, event)) in rows[start..end].iter().enumerate() {
        let mut decision = decide(saved, event);
        decision["index"] = json!(start + i);
        decisions.push(decision);
    }
    let next = (end < rows.len()).then(|| {
        json!({
            "version":VERSION, "catalog_version":CATALOG_VERSION, "offset":end
        })
    });
    json!({"decisions":decisions,"next":next})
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
            let result = pin(Some(&root), Path::new(path))
                .map_err(|_| "unsafe")
                .and_then(|file| Scan::default().read(file, Kind::Manifest));
            assert!(result.is_err());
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

    fn has(list: &Value, label: &str) -> bool {
        list.as_array().unwrap().iter().any(|v| v == label)
    }

    #[test]
    fn automatic_mixed_stack_uses_only_fixed_suggestions() {
        let f = Fixture::new();
        f.put("package.json", r#"{"scripts":{"build":"private-data","check":"private-data","test":"private-data","postinstall":"private-data"},"devDependencies":{"typescript":"private-data","svelte":"private-data"},"dependencies":{"@tauri-apps/api":"private-data"}}"#);
        f.put("package-lock.json", "private-data");
        f.put("src-tauri/Cargo.toml", "[package]\nname='private-data'");
        f.put("src-tauri/Cargo.lock", "private-data");
        f.put(".github/workflows/build.yml", "private-data");
        let p = discover(&f.0);
        assert_eq!(p["complete"], true);
        assert_eq!(p["usage"]["inputs"], 5);
        for label in [
            "rust",
            "typescript",
            "javascript",
            "tauri",
            "svelte",
            "monorepo",
        ] {
            assert!(has(&p["stack"], label));
        }
        for item in [
            json!({"cwd":".","argv":["npm","run","check"]}),
            json!({"cwd":"src-tauri","argv":["cargo","test"]}),
        ] {
            assert!(p["suggestions"]["check"]
                .as_array()
                .unwrap()
                .contains(&item));
        }
        assert!(has(&p["cache_hints"], "cargo registry"));
        assert!(has(&p["requirements"], "ci"));
        assert!(!p.to_string().contains("private-data"));
        for ignored in [
            ".git/Cargo.toml",
            ".env",
            ".hidden/Cargo.toml",
            "target/go.mod",
            "node_modules/example/package.json",
            "build/Makefile",
            "vendor/project.godot",
        ] {
            f.put(ignored, "private-data");
        }
        let again = discover(&f.0);
        assert_eq!(p["fingerprint"], again["fingerprint"]);
        assert_eq!(p["usage"]["bytes"], again["usage"]["bytes"]);
        f.put("src-tauri/Cargo.toml", "[package]\nname='other'");
        assert_ne!(p["fingerprint"], discover(&f.0)["fingerprint"]);
    }

    #[test]
    fn unrelated_projects_and_unfamiliar_fallback() {
        let started = std::time::Instant::now();
        for (file, label) in [
            ("lib.csproj", "csharp"),
            ("App.sln", "dotnet"),
            ("project.godot", "godot"),
            ("go.mod", "go"),
            ("pyproject.toml", "python"),
            ("CMakeLists.txt", "native"),
            ("Dockerfile", "containers"),
            ("schema.proto", "generated-schemas"),
            ("schema.prisma", "generated-schemas"),
            ("main.ts", "typescript"),
            ("index.js", "javascript"),
            ("notes.xyz", "unknown"),
        ] {
            let f = Fixture::new();
            f.put(file, "sample");
            let p = discover(&f.0);
            assert!(has(&p["stack"], label), "{file}");
            assert_eq!(p["impact"]["scope"], "full_project");
            if label == "unknown" {
                assert_eq!(p["suggestions"], json!({"build":[], "check":[]}));
                assert!(has(&p["unknowns"], "no recognized build root"));
            }
        }
        eprintln!(
            "12 synthetic roots including setup and cleanup: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn workspace_evidence_and_additive_hints_never_authorize_skips() {
        let f = Fixture::new();
        f.put("pnpm-workspace.yaml", "packages: [apps/*]");
        f.put("pnpm-lock.yaml", "");
        f.put(
            "apps/ui/package.json",
            r#"{"dependencies":{"lib":"workspace:*"},"scripts":{"test":"anything"}}"#,
        );
        f.put("apps/lib/package.json", r#"{"name":"lib"}"#);
        f.put("shared/schema.proto", "");
        let original = discover(&f.0);
        assert_eq!(
            original["dependencies"]["possible_local_edges"],
            json!([{"from":"apps/ui","to":"apps/lib"}])
        );
        assert!(has(&original["cache_hints"], "pnpm"));
        f.put(HINTS, r#"{"version":1,"stack":["python"],"requirements":["integration","skip-ci"],"remove":["schema"],"argv":["arbitrary"]}"#);
        let p = discover(&f.0);
        assert_ne!(original["fingerprint"], p["fingerprint"]);
        assert_eq!(original["suggestions"], p["suggestions"]);
        assert_eq!(original["impact"], p["impact"]);
        assert!(has(&p["stack"], "python"));
        for label in ["full", "schema", "integration", "check"] {
            assert!(has(&p["requirements"], label));
        }
        assert!(!p.to_string().contains("arbitrary"));
        assert!(!has(&p["requirements"], "skip-ci"));
        for invalid in ["{", r#"{"version":2,"requirements":["integration"]}"#] {
            f.put(HINTS, invalid);
            assert_eq!(discover(&f.0)["requirements"], original["requirements"]);
        }
    }

    #[test]
    fn input_directory_and_privacy_limits_are_explicit() {
        let f = Fixture::new();
        f.put("credentials/package.json", "private-data");
        f.put(".github/workflows/secret.yml", "private-data");
        for i in 0..=MAX_INPUTS {
            f.put(&format!("file{i}.proto"), "");
        }
        for i in 0..=MAX_DIRS {
            f.put(&format!("dir{i}/index.ts"), "");
        }
        let p = discover(&f.0);
        assert_eq!(p["complete"], false);
        for gap in ["input limit", "directory limit", "private input skipped"] {
            assert!(has(&p["gaps"], gap));
        }
        assert_eq!(p["usage"]["bytes"], 0);
        assert_eq!(p["usage"]["inputs"], MAX_INPUTS);
        assert_eq!(p["usage"]["directories"], MAX_DIRS);
    }
    #[test]
    fn local_references_resolve_only_to_observed_roots() {
        let f = Fixture::new();
        f.put("apps/cli/Cargo.toml", "[dependencies]\ncommon = { path = '../../shared' }\nexternal = { path = '../../../outside' }");
        f.put("shared/Cargo.toml", "[package]");
        f.put(
            "client/ui.csproj",
            r#"<ProjectReference Include="..\models\lib.csproj" />"#,
        );
        f.put("models/lib.csproj", "<Project />");
        let p = discover(&f.0);
        assert_eq!(
            p["dependencies"]["possible_local_edges"],
            json!([
                {"from":"apps/cli", "to":"shared"}, {"from":"client","to":"models"}
            ])
        );
        f.put("models/types.g.cs", "not read");
        let generated = discover(&f.0);
        assert!(has(&generated["requirements"], "schema"));
        assert_ne!(p["fingerprint"], generated["fingerprint"]);
        assert_eq!(p["manifest_fingerprint"], generated["manifest_fingerprint"]);
    }

    #[test]
    fn hints_never_displace_real_inputs_or_follow_a_private_link() {
        let f = Fixture::new();
        f.put("go.mod", "module sample");
        for i in 1..MAX_INPUTS {
            f.put(&format!("{i}.proto"), "");
        }
        let original = discover(&f.0);
        assert_eq!(original["complete"], true);
        f.put(HINTS, r#"{"version":1,"requirements":["lint"]}"#);
        let limited = discover(&f.0);
        assert!(has(&limited["gaps"], "input limit"));
        assert_eq!(original["requirements"], limited["requirements"]);
        assert_eq!(original["suggestions"], limited["suggestions"]);

        let large = Fixture::new();
        large.put(HINTS, vec![0; MAX_HINT_BYTES + 1]);
        let p = discover(&large.0);
        assert!(has(&p["gaps"], "project hints size limit"));
        assert_eq!(p["usage"]["bytes"], 0);

        let link = Fixture::new();
        symlink(f.0.join(".council"), link.0.join(".council")).unwrap();
        let p = discover(&link.0);
        assert_eq!(p["usage"]["bytes"], 0);
        assert_eq!(p["complete"], false);
    }

    #[test]
    fn scripts_use_declared_or_nearest_package_manager() {
        let f = Fixture::new();
        f.put("pnpm-lock.yaml", "");
        f.put("tools/package-lock.json", "");
        f.put(
            "tools/ui/package.json",
            r#"{"scripts":{"build":"anything"}}"#,
        );
        f.put(
            "tools/lib/package.json",
            r#"{"packageManager":"yarn@4","scripts":{"build":"anything"}}"#,
        );
        let p = discover(&f.0);
        assert_eq!(
            p["suggestions"]["build"],
            json!([
                {"cwd":"tools/lib","argv":["yarn","run","build"]},
                {"cwd":"tools/ui","argv":["npm","run","build"]}
            ])
        );
    }

    #[test]
    fn resume_after_deferral_and_replay_without_writing_or_losing_overrides() {
        let f = Fixture::new();
        f.put("go.mod", "module sample");
        let profile = discover(&f.0);
        let saved = json!({"overrides":{"checks":["custom"],"local":true},"other":42});
        for event in [Refresh::Inactive, Refresh::Offline] {
            let result = refresh_decision(&saved, event);
            assert_eq!(result["action"], "defer");
            assert_eq!(result["state"], saved);
        }
        let pending = refresh_decision(&saved, Refresh::Active(None));
        assert_eq!(pending["action"], "discover");
        let first = refresh_decision(&pending["state"], Refresh::Active(Some(&profile)));
        assert_eq!(first["action"], "adopt");
        let resumed: Value = serde_json::from_str(&first["state"].to_string()).unwrap();
        assert_eq!(resumed["overrides"], saved["overrides"]);
        assert_eq!(resumed["other"], 42);
        let again = refresh_decision(&resumed, Refresh::Active(Some(&profile)));
        assert_eq!(again["action"], "unchanged");
        assert_eq!(again["state"], resumed);
        let rollback = refresh_decision(&resumed, Refresh::Rollback);
        assert!(rollback["state"]["profile"].is_null());
        assert_eq!(rollback["state"]["overrides"], saved["overrides"]);
        let retry = refresh_decision(&rollback["state"], Refresh::Active(Some(&profile)));
        assert_eq!(retry["state"], rollback["state"]);
    }

    #[test]
    fn refresh_version_or_input_and_rollback_once() {
        let f = Fixture::new();
        f.put("Cargo.toml", "[package]");
        let a = discover(&f.0);
        let mut legacy = json!({"profile":a,"overrides":{"tool":"local"}});
        legacy["profile"]["version"] = json!(VERSION - 1);
        let updated = refresh_decision(&legacy, Refresh::Active(Some(&a)));
        assert_eq!(updated["reason"], "version changed");
        assert_eq!(updated["state"]["profile"], a);
        assert_eq!(updated["state"]["previous"], legacy["profile"]);

        f.put(".github/workflows/check.yml", "name: check");
        let b = discover(&f.0);
        let mut next = refresh_decision(&updated["state"], Refresh::Active(Some(&b)));
        assert_eq!(next["reason"], "fingerprint changed");
        assert_eq!(next["state"]["previous"], a);
        next["state"]["overrides"]["tool"] = json!("edited");
        let rollback = refresh_decision(&next["state"], Refresh::Rollback);
        assert_eq!(rollback["action"], "rollback");
        let restored = &rollback["state"];
        assert_eq!(restored["profile"], a);
        assert_eq!(restored["overrides"]["tool"], "edited");
        for event in [Refresh::Rollback, Refresh::Active(Some(&b))] {
            let replay = refresh_decision(restored, event);
            assert_eq!(replay["state"], *restored);
            assert_eq!(replay["action"], "unchanged");
        }
        f.put("Cargo.toml", "[workspace]");
        assert_eq!(
            refresh_decision(restored, Refresh::Active(Some(&discover(&f.0))))["action"],
            "refresh"
        );
    }

    #[test]
    fn incomplete_or_newer_profiles_never_replace_a_good_snapshot() {
        let f = Fixture::new();
        f.put("go.mod", "module sample");
        let current = discover(&f.0);
        let adopted = refresh_decision(&Value::Null, Refresh::Active(Some(&current)));
        assert_eq!(adopted["action"], "adopt");
        let good = &adopted["state"];
        f.put("Cargo.lock", vec![0; MAX_FILE + 1]);
        let partial = discover(&f.0);
        let mut future = current.clone();
        future["version"] = json!(VERSION + 1);
        for candidate in [&partial, &future, &Value::Null] {
            let result = refresh_decision(good, Refresh::Active(Some(candidate)));
            assert_eq!(result["action"], "defer");
            assert_eq!(result["state"], *good);
        }
        let saved = json!({"profile":future});
        let result = refresh_decision(&saved, Refresh::Active(Some(&current)));
        assert_eq!(result["action"], "defer");
        assert_eq!(result["state"], saved);
    }

    #[test]
    fn broken_json_cannot_replace_existing_requirements() {
        let f = Fixture::new();
        f.put("package.json", r#"{"scripts":{"test":"ignored"}}"#);
        f.put(HINTS, r#"{"version":1,"requirements":["integration"]}"#);
        let initial = discover(&f.0);
        assert!(has(&initial["requirements"], "integration"));
        let saved = json!({"profile":initial});
        for file in ["package.json", HINTS] {
            f.put(file, "{");
            let partial = discover(&f.0);
            assert_eq!(partial["complete"], false);
            let result = refresh_decision(&saved, Refresh::Active(Some(&partial)));
            assert_eq!(result["action"], "defer");
            assert_eq!(result["state"], saved);
            f.put(file, "{}");
        }
    }

    #[test]
    fn catalog_alone_recognizes_existing_framework_and_rollback_holds() {
        let f = Fixture::new();
        f.put(
            "package.json",
            r#"{"dependencies":{"astro":"^5"},"scripts":{"test":"ignored"}}"#,
        );
        f.put("package-lock.json", "{}");
        let old = discover_with_catalog(&f.0, 1);
        assert_eq!(old["javascript_frameworks"], json!(["unknown"]));
        assert_eq!(old["suggestions"]["build"], json!([]));
        let saved = json!({"profile":old, "overrides":{"build":"manual","extra":["audit"]}});
        assert_eq!(
            refresh_decision(&saved, Refresh::Catalog)["action"],
            "discover"
        );

        // Same checkout, no new hints, no new source or manifest, same format.
        let updated = discover(&f.0);
        for key in [
            "version",
            "manifest_fingerprint",
            "ci_fingerprint",
            "fingerprint",
            "usage",
        ] {
            assert_eq!(old[key], updated[key], "{key}");
        }
        assert_ne!(updated["catalog_version"], old["catalog_version"]);
        assert_eq!(updated["javascript_frameworks"], json!(["astro"]));
        assert_eq!(
            updated["suggestions"]["build"],
            json!([{"cwd":".","argv":["astro","build"]}])
        );
        assert_eq!(old["suggestions"]["check"], updated["suggestions"]["check"]);
        let result = refresh_decision(&saved, Refresh::Active(Some(&updated)));
        assert_eq!(result["action"], "refresh");
        assert_eq!(result["reason"], "catalog changed");
        let mut adopted = result["state"].clone();
        assert_eq!(adopted["profile"], updated);
        assert_eq!(adopted["overrides"], saved["overrides"]);
        for event in [Refresh::Catalog, Refresh::Active(Some(&updated))] {
            let replay = refresh_decision(&adopted, event);
            assert_eq!(replay["action"], "unchanged");
            assert_eq!(replay["state"], adopted);
        }
        adopted["overrides"]["build"] = json!("edited");
        let rollback = refresh_decision(&adopted, Refresh::Rollback);
        let restored = &rollback["state"];
        assert_eq!(restored["profile"], old);
        assert_eq!(restored["overrides"], adopted["overrides"]);
        for event in [
            Refresh::Catalog,
            Refresh::Active(Some(&updated)),
            Refresh::Rollback,
        ] {
            let replay = refresh_decision(restored, event);
            assert_eq!(replay["action"], "unchanged");
            assert_eq!(replay["state"], *restored);
        }
        // An earlier hold for these exact input bytes cannot suppress a new adapter.
        let held_old = json!({"held":old, "profile":null});
        assert_eq!(
            refresh_decision(&held_old, Refresh::Catalog)["action"],
            "discover"
        );
        assert_eq!(
            refresh_decision(&held_old, Refresh::Active(Some(&updated)))["action"],
            "adopt"
        );
    }

    #[test]
    fn pre_catalog_profiles_are_stale_and_newer_catalogs_are_protected() {
        let f = Fixture::new();
        f.put("go.mod", "module demo");
        let profile = discover(&f.0);
        let mut saved = json!({"profile":profile});
        saved["profile"]
            .as_object_mut()
            .unwrap()
            .remove("catalog_version");
        assert_eq!(
            refresh_decision(&saved, Refresh::Catalog)["action"],
            "discover"
        );
        assert_eq!(
            refresh_decision(&saved, Refresh::Active(Some(&profile)))["reason"],
            "catalog changed"
        );
        saved["profile"]["catalog_version"] = json!(CATALOG_VERSION + 1);
        for event in [Refresh::Catalog, Refresh::Active(Some(&profile))] {
            let result = refresh_decision(&saved, event);
            assert_eq!(result["action"], "defer");
            assert_eq!(result["state"], saved);
        }
    }

    #[test]
    fn rollout_resumes_past_deferred_rows_and_writes_each_upgrade_once() {
        let f = Fixture::new();
        f.put("package.json", r#"{"dependencies":{"astro":"^5"}}"#);
        let saved =
            json!({"profile":discover_with_catalog(&f.0, 1), "overrides":{"build":"manual"}});
        let current = discover(&f.0);
        let mut rows = [
            (&saved, Refresh::Inactive),
            (&saved, Refresh::Offline),
            (&saved, Refresh::Catalog),
        ];
        let first = refresh_page(&rows, &Value::Null, 2);
        assert_eq!(
            first["decisions"],
            json!([
                {"index":0,"action":"defer","reason":"inactive"},
                {"index":1,"action":"defer","reason":"offline"}
            ])
        );
        let cursor: Value = serde_json::from_str(&first["next"].to_string()).unwrap();
        let pending = refresh_page(&rows, &cursor, 2);
        assert_eq!(pending["decisions"][0]["index"], 2);
        assert_eq!(pending["decisions"][0]["action"], "discover");
        assert!(pending["next"].is_null());

        // A user edit between planning and adoption must win.
        let mut edited = saved.clone();
        edited["overrides"]["build"] = json!("edited");
        rows[2] = (&edited, Refresh::Active(Some(&current)));
        let completed = refresh_page(&rows, &cursor, 2);
        let applied = &completed["decisions"][0];
        assert_eq!(applied["action"], "refresh");
        assert_eq!(applied["state"]["overrides"], edited["overrides"]);
        rows[2] = (&applied["state"], Refresh::Catalog);

        // Deferred projects become eligible later. Replaying the adopted
        // project requires neither a write nor another discovery.
        rows[0].1 = Refresh::Catalog;
        rows[1].1 = Refresh::Catalog;
        let retry = refresh_page(&rows, &Value::Null, 3);
        for (i, row) in rows.iter_mut().enumerate().take(2) {
            assert_eq!(retry["decisions"][i]["action"], "discover");
            row.1 = Refresh::Active(Some(&current));
        }
        let catch_up = refresh_page(&rows, &Value::Null, 3);
        assert_eq!(catch_up["decisions"][2]["action"], "unchanged");
        assert!(catch_up["decisions"][2].get("state").is_none());
        for (i, row) in rows.iter_mut().enumerate().take(2) {
            let upgraded = &catch_up["decisions"][i]["state"];
            assert_eq!(upgraded["profile"], current);
            assert_eq!(upgraded["overrides"], saved["overrides"]);
            *row = (upgraded, Refresh::Catalog);
        }
        let replay = refresh_page(&rows, &Value::Null, 3);
        for result in replay["decisions"].as_array().unwrap() {
            assert_eq!(result["action"], "unchanged");
            assert!(result.get("state").is_none());
        }
    }

    #[test]
    fn rollout_hard_cap_and_cursor_are_catalog_scoped() {
        let rows = [(&Value::Null, Refresh::Catalog); MAX_REFRESH_PAGE + 1];
        let first = refresh_page(&rows, &Value::Null, usize::MAX);
        assert_eq!(
            first["decisions"].as_array().unwrap().len(),
            MAX_REFRESH_PAGE
        );
        let last = refresh_page(&rows, &first["next"], usize::MAX);
        assert_eq!(last["decisions"].as_array().unwrap().len(), 1);
        assert_eq!(last["decisions"][0]["index"], MAX_REFRESH_PAGE);
        assert!(last["next"].is_null());
        let mut stale = first["next"].clone();
        stale["catalog_version"] = json!(CATALOG_VERSION - 1);
        let restarted = refresh_page(&rows, &stale, 1);
        assert_eq!(restarted["decisions"][0]["index"], 0);
        assert_eq!(
            refresh_page(&[], &first["next"], 1),
            json!({"decisions":[],"next":null})
        );
        assert_eq!(refresh_page(&rows, &Value::Null, 0)["decisions"], json!([]));
    }
}
