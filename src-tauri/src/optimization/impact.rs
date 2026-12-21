//! Advisory impact over a bounded, caller-supplied snapshot. No filesystem,
//! package manager, build evaluation or check selection. Edges point from a
//! consumer to a local dependency. Propagation walks the reverse direction.
//!
//! T214 may use `affected` only to stably prioritize already-ready checks after
//! fixing the plan, identities and exclusions. Preserve prerequisite order and
//! all full checks. Keep impact out of plan/check IDs, cache keys and exclusion
//! decisions. On fallback, retain the original order and ignore all graph data.

//! This standalone experiment is intentionally absent from the app module tree.
//! Run from the repository root with Rust, a native linker and cached dependencies.
//! The temporary directory holds the manifest, lockfile and build outputs.
//!
//! ```sh
//! scratch=$(mktemp -d) || exit 1
//! cat > "$scratch/Cargo.toml" <<EOF
//! [package]
//! name = "council-impact-test"
//! version = "0.0.0"
//! edition = "2021"
//! [lib]
//! path = "$PWD/src-tauri/src/optimization/impact.rs"
//! [dependencies]
//! serde_json = "=1.0.157"
//! EOF
//! cargo test --offline -j1 --manifest-path "$scratch/Cargo.toml" --lib
//! ```

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_FILES: usize = 96;
const MAX_FILE_BYTES: usize = 64 * 1024;
const MAX_BYTES: usize = 512 * 1024;
const MAX_PATH: usize = 240;
const MAX_CHANGES: usize = 128;
const MAX_REFS: usize = 256;
const UNSUPPORTED: &str = "unsupported or dynamic manifest";
const UNRESOLVED: &str = "unresolved local reference";
const UNSAFE: &str = "unsafe or nonliteral path";
const AMBIGUOUS: &str = "ambiguous project or reference";
const LIMIT: &str = "snapshot limit";
type Result<T> = std::result::Result<T, &'static str>;
type Roots = BTreeSet<String>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Family {
    Cargo,
    Node,
    Dotnet,
    Go,
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or((".", path))
}

// Snapshot paths must already be canonical. References alone may use ".."
// within the snapshot. Never rebase an absolute or drive-relative reference.
fn resolve<'a>(base: &'a str, reference: &'a str) -> Result<String> {
    if reference.is_empty() || reference.len() > MAX_PATH {
        return Err(UNSAFE);
    }
    let mut parts: Vec<&'a str> = base.split('/').filter(|p| *p != ".").collect();
    for part in reference.split('/') {
        match part {
            "." => {}
            ".." => {
                parts.pop().ok_or(UNSAFE)?;
            }
            _ if !part.is_empty()
                && part.trim() == part
                && !part.ends_with('.')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-@ ".contains(&b)) =>
            {
                parts.push(part);
            }
            _ => return Err(UNSAFE),
        }
    }
    let path = if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    };
    if path.len() > MAX_PATH {
        return Err(UNSAFE);
    }
    Ok(path)
}

fn canonical(path: &str) -> Result<()> {
    if path == "." || resolve(".", path)? != path {
        return Err(UNSAFE);
    }
    Ok(())
}

#[derive(Default)]
struct Graph {
    files: Roots,
    roots: BTreeMap<String, Family>,
    edges: BTreeSet<(String, String)>,
    names: BTreeMap<String, String>,
    node_workspaces: BTreeMap<String, String>,
    virtual_roots: Roots,
    refs: usize,
}

impl Graph {
    fn charge(&mut self) -> Result<()> {
        self.refs += 1;
        if self.refs > MAX_REFS {
            return Err(LIMIT);
        }
        Ok(())
    }

    // Only exact, observed filenames may be targets. Directory references
    // imply the adapter's manifest, never the first matching sibling.
    fn target(&mut self, from: &str, raw: &str, implied: Option<&str>) -> Result<String> {
        self.charge()?;
        let mut path = resolve(from, raw)?;
        if let Some(file) = implied {
            if split(&path).1 != file {
                path = resolve(&path, file)?;
            }
        }
        if !self.files.contains(&path) {
            return Err(UNRESOLVED);
        }
        Ok(split(&path).0.to_owned())
    }

    fn edge(&mut self, consumer: &str, dependency: String) {
        self.edges.insert((consumer.to_owned(), dependency));
    }

    fn load(&mut self, inputs: &[(&str, &str)]) -> Result<()> {
        if inputs.is_empty() {
            return Err("unknown project");
        }
        if inputs.len() > MAX_FILES {
            return Err(LIMIT);
        }
        let mut bytes = 0;
        for &(_, data) in inputs {
            if data.len() > MAX_FILE_BYTES || data.len() > MAX_BYTES - bytes {
                return Err(LIMIT);
            }
            bytes += data.len();
        }
        // Bound comparisons first. A stable traversal also gives a deterministic
        // reason when different manifests fail for different reasons.
        if inputs.iter().any(|(path, _)| path.len() > MAX_PATH) {
            return Err(UNSAFE);
        }
        let mut ordered = inputs.to_vec();
        ordered.sort_unstable_by(|a, b| a.0.cmp(b.0));
        let inputs = ordered.as_slice();
        let mut unknown = false;
        for &(path, _) in inputs {
            canonical(path)?;
            if !self.files.insert(path.to_owned()) {
                return Err(AMBIGUOUS);
            }
            let (dir, file) = split(path);
            let family = match file {
                "Cargo.toml" => Family::Cargo,
                "go.mod" | "go.work" => Family::Go,
                "package.json" | "tsconfig.json" => Family::Node,
                _ if file.ends_with(".csproj") => Family::Dotnet,
                _ => {
                    unknown = true;
                    continue;
                }
            };
            if let Some(old) = self.roots.insert(dir.to_owned(), family) {
                // A package and tsconfig, or a Go module and workspace, can
                // share a directory. Exact duplicate filenames failed above.
                if old != family || !matches!(family, Family::Node | Family::Go) {
                    return Err(AMBIGUOUS);
                }
            }
        }

        if unknown {
            return Err("unknown manifest");
        }
        let mut workspace = Workspace::default();
        let mut go = GoSnapshot::default();
        let mut js = Vec::new();
        for &(path, data) in inputs {
            let (dir, file) = split(path);
            match file {
                "Cargo.toml" => cargo(self, &mut workspace, dir, data)?,
                "go.mod" | "go.work" => go.read(self, dir, file == "go.work", data)?,
                "package.json" | "tsconfig.json" => {
                    let doc = json_manifest(data)?;
                    if file == "package.json" {
                        if let Some(value) = doc.get("name") {
                            let name = value.as_str().ok_or(UNSUPPORTED)?;
                            if !package_name(name)
                                || self.names.insert(name.into(), dir.into()).is_some()
                            {
                                return Err(AMBIGUOUS);
                            }
                        }
                        if let Some(members) = doc.get("workspaces") {
                            // Only a pure workspace aggregator can be ignored as an
                            // ancestor. A co-located tsconfig may compile descendants.
                            let aggregate = doc.as_object().is_some_and(|object| {
                                object.keys().all(|k| {
                                    matches!(k.as_str(), "workspaces" | "private" | "packageManager")
                                })
                            });
                            if aggregate && !self.files.contains(&resolve(dir, "tsconfig.json")?) {
                                self.virtual_roots.insert(dir.to_owned());
                            }
                            if self.node_workspaces.insert(dir.into(), dir.into()).is_some() {
                                return Err(AMBIGUOUS);
                            }
                            let list = members.get("packages").unwrap_or(members);
                            for member in list.as_array().ok_or(UNSUPPORTED)? {
                                let raw = member.as_str().ok_or(UNSUPPORTED)?;
                                let target = self.target(dir, raw, Some("package.json"))?;
                                if self.node_workspaces.insert(target, dir.into()).is_some() {
                                    return Err(AMBIGUOUS);
                                }
                            }
                        }
                    }
                    js.push((dir, file, doc));
                }
                _ => dotnet(self, dir, data)?,
            }
        }
        // Resolve inheritance and package names after indexing every project.
        go.connect(self)?;
        for (dir, name) in workspace.uses {
            let root = workspace.members.get(&dir).ok_or(UNRESOLVED)?;
            let dep = workspace.paths.get(&(root.clone(), name)).ok_or(UNRESOLVED)?;
            self.edge(&dir, dep.clone());
        }
        for (dir, file, doc) in js {
            javascript(self, dir, file, &doc)?;
        }
        if self.edges.iter().any(|(_, to)| self.virtual_roots.contains(to)) {
            return Err(UNRESOLVED);
        }
        Ok(())
    }

    fn owner(&self, change: &str) -> Result<String> {
        canonical(change)?;
        let (mut dir, file) = split(change);
        let extension = file.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
        loop {
            if let Some(family) = self.roots.get(dir) {
                let source = match family {
                    Family::Cargo => extension == "rs" && file != "build.rs",
                    Family::Node => matches!(extension, "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs"),
                    Family::Dotnet => extension == "cs",
                    Family::Go => extension == "go" && !file.ends_with(".pb.go"),
                };
                if !source
                    || self.virtual_roots.contains(dir)
                    || file.contains(".generated.")
                    || file.ends_with(".g.cs")
                    || file.contains(".config.")
                    || change.split('/').any(|p| p.starts_with('.'))
                {
                    return Err("shared or unknown change");
                }
                // A nested manifest does not prove its parent excludes the
                // same sources. Check whole path components up to the root.
                let mut parent = dir;
                while parent != "." {
                    parent = split(parent).0;
                    if self.roots.contains_key(parent) && !self.virtual_roots.contains(parent) {
                        return Err(AMBIGUOUS);
                    }
                }
                return Ok(dir.to_owned());
            }
            if dir == "." {
                return Err("unknown owner");
            }
            dir = split(dir).0;
        }
    }

    fn propagate(&self, changed: &[&str]) -> Result<Roots> {
        if changed.is_empty() {
            return Err("unknown changes");
        }
        if changed.len() > MAX_CHANGES {
            return Err(LIMIT);
        }
        if self.roots.values().copied().collect::<BTreeSet<_>>().len() != 1 {
            return Err("mixed stacks");
        }

        // Process leaves first. A node is ready only once all its dependencies
        // are processed, so diamonds converge and a cycle cannot spin.
        if changed.iter().any(|path| path.len() > MAX_PATH) {
            return Err(UNSAFE);
        }
        let mut changes = changed.to_vec();
        changes.sort_unstable();
        let mut affected = Roots::new();
        for path in changes {
            affected.insert(self.owner(path)?);
        }
        let mut pending: BTreeMap<&str, usize> =
            self.roots.keys().map(|root| (root.as_str(), 0)).collect();
        let mut consumers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (from, to) in &self.edges {
            *pending.get_mut(from.as_str()).ok_or(UNRESOLVED)? += 1;
            consumers.entry(to.as_str()).or_default().push(from.as_str());
        }
        let mut ready: VecDeque<&str> = pending
            .iter()
            .filter_map(|(&root, &n)| (n == 0).then_some(root))
            .collect();
        let mut visited = 0;
        while let Some(root) = ready.pop_front() {
            visited += 1;
            for &user in consumers.get(root).into_iter().flatten() {
                if affected.contains(root) {
                    affected.insert(user.to_owned());
                }
                let count = pending.get_mut(user).ok_or(UNRESOLVED)?;
                *count -= 1;
                if *count == 0 {
                    ready.push_back(user);
                }
            }
        }
        if visited != pending.len() {
            return Err("dependency cycle");
        }
        Ok(affected)
    }
}

/// Analyze relative (manifest path, UTF-8 text) pairs and changed source paths
/// (both names for renames). Supply only safely pinned inputs and set complete
/// false on scan gaps. The returned affected roots are for ordering full checks
/// only. On fallback even the root inventory can be partial. Never skip checks.
/// Go edges cover declared requirements only. Supply `go.mod` and `go.work`
/// text, with `go.sum` and `go.work.sum` changes in `changed`.
pub fn impact(manifests: &[(&str, &str)], changed: &[&str], complete: bool) -> Value {
    let mut graph = Graph::default();
    let result = graph.load(manifests).and_then(|()| {
        if !complete {
            return Err("incomplete snapshot");
        }
        graph.propagate(changed)
    });
    // Edges are publishable only as a complete set. A failed adapter may
    // already have recorded a prefix of its references.
    if result.is_err() {
        graph.edges.clear();
    }
    let roots: Vec<_> = graph.roots.keys().collect();
    let edges: Vec<_> = graph
        .edges
        .iter()
        .map(|(from, to)| json!({"from":from, "to":to}))
        .collect();
    let reason = result.as_ref().err().copied();
    let affected = result.unwrap_or_else(|_| graph.roots.keys().cloned().collect());
    json!({
        "version": 1, "scope": "full_project", "requirements": ["full"],
        "advisory_only": true, "fallback": reason.is_some(), "reason": reason,
        "roots": roots, "edges": edges, "affected": affected,
        "limits": {"manifests": MAX_FILES, "bytes": MAX_BYTES, "file_bytes": MAX_FILE_BYTES,
                   "path_bytes": MAX_PATH, "references": MAX_REFS, "changes": MAX_CHANGES}
    })
}

// Go module names are exact identities (including any /vN suffix). A use
// directive supplies membership. A replace directive redirects resolution.
// Neither alone establishes a dependency.
#[derive(Default)]
struct GoSnapshot {
    modules: BTreeMap<String, String>, // module path -> directory
    members: BTreeMap<String, String>, // module directory -> workspace directory
    requires: BTreeSet<(String, String)>,
    module_replaces: BTreeMap<(String, String), String>,
    work_replaces: BTreeMap<(String, String), String>,
}

fn go_name(name: &str) -> Result<String> {
    if name.len() > MAX_PATH
        || name.split('/').any(|s| {
            s.is_empty()
                || s.starts_with('.')
                || s.ends_with('.')
                || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return Err(UNSAFE);
    }
    Ok(name.to_owned())
}

// Numeric Go releases and plain vX.Y.Z requirements only. For major
// versions 2 and above the module path must carry the same /vN suffix.
fn go_version(version: &str, module: Option<&str>) -> bool {
    let mut count = 0;
    for part in version.split('.') {
        if part.is_empty()
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            return false;
        }
        count += 1;
    }
    let Some(name) = module else {
        return count == 2 || count == 3;
    };
    let suffix = name
        .rsplit_once('/')
        .and_then(|(_, tail)| tail.strip_prefix('v'))
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    count == 3 && match version.split('.').next() {
        Some("0" | "1") => suffix.is_none(),
        major => suffix == major,
    }
}

// Both use and replace designate directories, never a manifest filename.
// Require an exact go.mod in the supplied snapshot, even for unused replaces.
fn go_dir(graph: &Graph, base: &str, raw: &str) -> Result<String> {
    let dir = resolve(base, raw)?;
    if !graph.files.contains(&resolve(&dir, "go.mod")?) {
        return Err(UNRESOLVED);
    }
    Ok(dir)
}

impl GoSnapshot {
    fn read(&mut self, graph: &mut Graph, dir: &str, work: bool, data: &str) -> Result<()> {
        if work && !graph.files.contains(&resolve(dir, "go.mod")?) {
            graph.virtual_roots.insert(dir.to_owned());
        }
        let mut block = None;
        let mut declared = false;
        let mut has_go_version = false;
        for raw in data.lines() {
            // Accept line comments, including "// indirect", without treating
            // a doubled separator inside a path as the start of a comment.
            let line = match raw.split_once("//") {
                Some((s, _)) if s.is_empty() || s.ends_with(char::is_whitespace) => s,
                Some(_) => return Err(UNSAFE),
                None => raw,
            };
            // The longest supported statement is four tokens. Keep one more
            // to reject extra arguments without collecting an entire line.
            let words: Vec<_> = line.split_ascii_whitespace().take(5).collect();
            if words.is_empty() {
                continue;
            }
            let (directive, args) = if let Some(kind) = block {
                if matches!(words.as_slice(), [")"]) {
                    block = None;
                    continue;
                }
                (kind, words.as_slice())
            } else {
                let (&kind, args) = words.split_first().ok_or(UNSUPPORTED)?;
                if matches!(args, ["("]) && matches!(kind, "use" | "require" | "replace") {
                    if (kind == "use" && !work) || (kind == "require" && work) {
                        return Err(UNSUPPORTED);
                    }
                    block = Some(kind);
                    continue;
                }
                (kind, args)
            };
            match (directive, args) {
                ("go", [version]) if !has_go_version && go_version(version, None) => {
                    has_go_version = true;
                }
                ("module", [name]) if !work => {
                    if declared || self.modules.insert(go_name(name)?, dir.into()).is_some() {
                        return Err(AMBIGUOUS);
                    }
                    declared = true;
                }
                ("use", [path]) if work => {
                    graph.charge()?;
                    let member = go_dir(graph, dir, path)?;
                    if self.members.insert(member, dir.into()).is_some() {
                        return Err(AMBIGUOUS);
                    }
                    declared = true;
                }
                ("require", [name, version]) if !work => {
                    graph.charge()?;
                    let v = version.strip_prefix('v').ok_or(UNSUPPORTED)?;
                    if !go_version(v, Some(name)) {
                        return Err(UNSUPPORTED);
                    }
                    if !self.requires.insert((dir.into(), go_name(name)?)) {
                        return Err(AMBIGUOUS);
                    }
                }
                ("replace", [name, "=>", path]) => {
                    graph.charge()?;
                    if !matches!(*path, "." | "..")
                        && !path.starts_with("./")
                        && !path.starts_with("../")
                    {
                        return Err(UNSAFE);
                    }
                    let target = go_dir(graph, dir, path)?;
                    let rules = if work {
                        &mut self.work_replaces
                    } else {
                        &mut self.module_replaces
                    };
                    if rules.insert((dir.into(), go_name(name)?), target).is_some() {
                        return Err(AMBIGUOUS);
                    }
                }
                // No network, version selection, quoted paths or evaluation.
                _ => return Err(UNSUPPORTED),
            }
        }
        if block.is_some() || !declared {
            return Err(UNSUPPORTED);
        }
        Ok(())
    }

    fn connect(&self, graph: &mut Graph) -> Result<()> {
        // Resolve only after seeing every module. A replacement must match
        // the named module, regardless of the order of the input files.
        for ((_, name), target) in self.module_replaces.iter().chain(&self.work_replaces) {
            if self.modules.get(name) != Some(target) {
                return Err(UNRESOLVED);
            }
        }
        // A workspace cannot replace one of its own main modules at
        // all versions. Conflicting or version-specific rules need Go.
        for ((owner, _), target) in &self.work_replaces {
            if self.members.get(target) == Some(owner) {
                return Err(AMBIGUOUS);
            }
        }
        for (consumer, name) in &self.requires {
            let target = self.modules.get(name).ok_or(UNRESOLVED)?;
            let local = self
                .module_replaces
                .contains_key(&(consumer.clone(), name.clone()));
            let workspace = self.members.get(consumer).is_some_and(|owner| {
                self.members.get(target) == Some(owner)
                    || self
                        .work_replaces
                        .contains_key(&(owner.clone(), name.clone()))
            });
            if !local && !workspace {
                return Err(UNRESOLVED);
            }
            graph.edge(consumer, target.clone());
        }
        Ok(())
    }
}

// A deliberately small Cargo subset. Members are exact directories. Inherited
// paths are relative to the workspace manifest, not the consuming crate.
#[derive(Default)]
struct Workspace {
    members: BTreeMap<String, String>,
    paths: BTreeMap<(String, String), String>,
    uses: Vec<(String, String)>,
}

fn quoted(s: &str) -> Result<&str> {
    let s = s.trim();
    let value = s
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| s.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .ok_or(UNSUPPORTED)?;
    if value.is_empty() || value.contains(['"', '\'', '\n', '\r']) {
        return Err(UNSUPPORTED);
    }
    Ok(value)
}

fn assignment(s: &str) -> Result<(&str, &str)> {
    let (key, value) = s.split_once('=').ok_or(UNSUPPORTED)?;
    Ok((key.trim(), value.trim()))
}

fn ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_PATH
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn cargo_dep(
    graph: &mut Graph,
    ws: &mut Workspace,
    dir: &str,
    name: &str,
    fields: &str,
    shared: bool,
) -> Result<()> {
    if !ident(name) {
        return Err(UNSUPPORTED);
    }
    let mut source = None;
    for field in fields.split(',') {
        let (key, value) = assignment(field)?;
        match key {
            "path" | "workspace" if source.is_none() => source = Some((key, value)),
            "package" | "version" => {
                quoted(value)?;
            }
            _ => return Err(UNSUPPORTED),
        }
    }
    match source {
        Some(("path", value)) => {
            let target = graph.target(dir, quoted(value)?, Some("Cargo.toml"))?;
            if shared {
                if ws.paths.insert((dir.into(), name.into()), target).is_some() {
                    return Err(AMBIGUOUS);
                }
            } else {
                graph.edge(dir, target);
            }
        }
        Some(("workspace", "true")) if !shared => {
            graph.charge()?;
            ws.uses.push((dir.into(), name.into()));
        }
        _ => return Err(UNRESOLVED),
    }
    Ok(())
}

fn cargo(graph: &mut Graph, ws: &mut Workspace, dir: &str, data: &str) -> Result<()> {
    let mut lines = data.lines().map(|line| line.split('#').next().unwrap_or("").trim());
    let mut table = "";
    let mut seen = BTreeSet::new();
    let mut package = false;
    let mut workspace = false;
    while let Some(line) = lines.next() {
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            table = header.strip_suffix(']').ok_or(UNSUPPORTED)?.trim();
            if table.len() > MAX_PATH || table.is_empty() {
                return Err(UNSUPPORTED);
            }
            if table == "workspace" {
                workspace = true;
                if ws.members.insert(dir.into(), dir.into()).is_some() {
                    return Err(AMBIGUOUS);
                }
            }
            continue;
        }
        let (key, value) = assignment(line)?;
        if key.len() > MAX_PATH || !seen.insert((table, key)) {
            return Err(AMBIGUOUS);
        }
        match (table, key) {
            ("package", "name") => {
                if !ident(quoted(value)?) {
                    return Err(UNSUPPORTED);
                }
                package = true;
            }
            ("package", "edition" | "version" | "rust-version") | ("workspace", "resolver") => {
                quoted(value)?;
            }
            ("workspace", "members") => {
                let mut list = value.to_owned();
                while !list.ends_with(']') {
                    list.push(' ');
                    list.push_str(lines.next().ok_or(UNSUPPORTED)?);
                }
                let body = list.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
                    .ok_or(UNSUPPORTED)?.trim();
                if !body.is_empty() {
                    for item in body.trim_end_matches(',').split(',') {
                        let member = graph.target(dir, quoted(item)?, Some("Cargo.toml"))?;
                        if ws.members.insert(member, dir.into()).is_some() {
                            return Err(AMBIGUOUS);
                        }
                    }
                }
            }
            ("dependencies" | "build-dependencies" | "dev-dependencies" | "workspace.dependencies", _) => {
                let shared = table == "workspace.dependencies";
                if let Some(name) = key.strip_suffix(".workspace") {
                    if shared || value != "true" {
                        return Err(UNSUPPORTED);
                    }
                    cargo_dep(graph, ws, dir, name, "workspace=true", false)?;
                } else {
                    let fields = value
                        .strip_prefix('{')
                        .and_then(|v| v.strip_suffix('}'))
                        .ok_or(UNRESOLVED)?;
                    cargo_dep(graph, ws, dir, key, fields, shared)?;
                }
            }
            (_, "path" | "workspace") => {
                let (kind, name) = table.rsplit_once('.').ok_or(UNSUPPORTED)?;
                if !matches!(kind, "dependencies" | "build-dependencies" | "dev-dependencies" | "workspace.dependencies") {
                    return Err(UNSUPPORTED);
                }
                cargo_dep(graph, ws, dir, name, line, kind == "workspace.dependencies")?;
            }
            _ => return Err(UNSUPPORTED),
        }
    }
    if !package {
        if !workspace {
            return Err(UNSUPPORTED);
        }
        graph.virtual_roots.insert(dir.to_owned());
    }
    Ok(())
}

// serde_json keeps only one value for each decoded object key. In valid
// JSON every colon outside a string represents one member. Any overwrite
// strictly reduces the total, even for escaped keys or objects inside arrays.
fn json_manifest(data: &str) -> Result<Value> {
    fn members(value: &Value) -> usize {
        match value {
            Value::Object(map) => map.len() + map.values().map(members).sum::<usize>(),
            Value::Array(items) => items.iter().map(members).sum(),
            _ => 0,
        }
    }

    let doc: Value = serde_json::from_str(data).map_err(|_| UNSUPPORTED)?;
    if !doc.is_object() {
        return Err(UNSUPPORTED);
    }
    let mut bytes = data.bytes();
    let mut quoted = false;
    let mut count = 0;
    while let Some(byte) = bytes.next() {
        match byte {
            b'\\' if quoted => {
                bytes.next().ok_or(UNSUPPORTED)?;
            }
            b'"' => quoted = !quoted,
            b':' if !quoted => count += 1,
            _ => {}
        }
    }
    if count != members(&doc) {
        return Err(AMBIGUOUS);
    }
    Ok(doc)
}

fn package_name(name: &str) -> bool {
    let valid = |s: &str| !s.is_empty() && s != "." && s != ".."
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if name.len() > MAX_PATH {
        return false;
    }
    match name.strip_prefix('@') {
        Some(s) => s.split_once('/').is_some_and(|(org, pkg)| valid(org) && valid(pkg)),
        None => valid(name),
    }
}

fn javascript(graph: &mut Graph, dir: &str, file: &str, doc: &Value) -> Result<()> {
    if file == "tsconfig.json" {
        if ["extends", "include", "exclude", "files"]
            .iter()
            .any(|key| doc.get(*key).is_some())
            || ["paths", "rootDirs", "baseUrl", "plugins"]
                .iter()
                .any(|key| doc["compilerOptions"].get(*key).is_some())
        {
            return Err(UNSUPPORTED);
        }
        if let Some(refs) = doc.get("references") {
            for item in refs.as_array().ok_or(UNSUPPORTED)? {
                let raw = item["path"].as_str().ok_or(UNSUPPORTED)?;
                let target = graph.target(dir, raw, Some("tsconfig.json"))?;
                graph.edge(dir, target);
            }
        }
        return Ok(());
    }

    if ["imports", "overrides", "resolutions"].iter().any(|key| doc.get(*key).is_some()) {
        return Err(UNSUPPORTED);
    }
    for key in ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"] {
        let Some(deps) = doc.get(key) else { continue };
        for (name, spec) in deps.as_object().ok_or(UNSUPPORTED)? {
            if !package_name(name) {
                return Err(UNSAFE);
            }
            let spec = spec.as_str().ok_or(UNSUPPORTED)?;
            let local = spec.strip_prefix("file:").or_else(|| spec.strip_prefix("link:"));
            let target = if let Some(path) = local {
                graph.target(dir, path, Some("package.json"))?
            } else {
                // The star in workspace:* is a version selector. The package
                // name itself must identify exactly one observed workspace.
                if !matches!(spec, "workspace:*" | "workspace:^" | "workspace:~") {
                    return Err(UNRESOLVED);
                }
                graph.charge()?;
                let target = graph.names.get(name).ok_or(UNRESOLVED)?;
                let owner = graph.node_workspaces.get(dir).ok_or(UNRESOLVED)?;
                if graph.node_workspaces.get(target) != Some(owner) {
                    return Err(UNRESOLVED);
                }
                target.to_owned()
            };
            graph.edge(dir, target);
        }
    }
    Ok(())
}

// Only literal, unconditional ProjectReference elements. Do not expand
// entities, imports, properties, item lists, tasks or build conditions.
fn dotnet(graph: &mut Graph, dir: &str, data: &str) -> Result<()> {
    if data.contains(['&', '$', '%', '*', '?', ';']) || data.contains("@(") {
        return Err(UNSUPPORTED);
    }
    let mut stack: Vec<&str> = Vec::new();
    let mut project = false;
    let mut tags = data.trim().split('<');
    if tags.next() != Some("") {
        return Err(UNSUPPORTED);
    }
    for tag in tags {
        let (inside, text) = tag.split_once('>').ok_or(UNSUPPORTED)?;
        let inside = inside.trim();
        if let Some(close) = inside.strip_prefix('/') {
            if stack.pop() != Some(close) {
                return Err(UNSUPPORTED);
            }
        } else {
            let empty = inside.ends_with('/');
            let inside = inside.strip_suffix('/').unwrap_or(inside).trim();
            let (name, attrs) = inside.split_once(char::is_whitespace).unwrap_or((inside, ""));
            let attrs = attrs.trim();
            match (stack.last().copied(), name) {
                (None, "Project") if !project => {
                    project = true;
                    if !attrs.is_empty() {
                        let (key, value) = assignment(attrs)?;
                        if key != "Sdk" || !package_name(quoted(value)?) {
                            return Err(UNSUPPORTED);
                        }
                    }
                }
                (Some("Project"), "ItemGroup" | "PropertyGroup") if attrs.is_empty() => {}
                (Some("PropertyGroup"), "TargetFramework" | "TargetFrameworks") if attrs.is_empty() => {}
                (Some("ItemGroup"), "ProjectReference") => {
                    let (key, value) = assignment(attrs)?;
                    let raw = quoted(value)?;
                    if key != "Include" || !raw.ends_with(".csproj") || raw.len() > MAX_PATH {
                        return Err(UNSUPPORTED);
                    }
                    let target = graph.target(dir, &raw.replace('\\', "/"), None)?;
                    graph.edge(dir, target);
                }
                _ => return Err(UNSUPPORTED),
            }
            if !empty {
                stack.push(name);
            }
        }
        if !text.trim().is_empty()
            && !matches!(stack.last().copied(), Some("TargetFramework" | "TargetFrameworks"))
        {
            return Err(UNSUPPORTED);
        }
    }
    if !project || !stack.is_empty() {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO: &[(&str, &str)] = &[
        ("apps/ui/Cargo.toml", r#"[package]
name = "ui"
[build-dependencies.api]
path = "../../api""#),
        ("api/Cargo.toml", r#"[package]
name = "api"
[dependencies]
shared.workspace = true"#),
        ("shared/Cargo.toml", r#"[package]
name = "shared""#),
        ("shared-extra/Cargo.toml", r#"[package]
name = "other""#),
        ("Cargo.toml", r#"[workspace]
members = [
    "apps/ui", "api",
    "shared", "shared-extra",
]
[workspace.dependencies]
shared = { path = "shared" }"#),
    ];

    const NODE: &[(&str, &str)] = &[
        ("package.json", r#"{"workspaces":["ui","lib","core","unrelated"]}"#),
        ("ui/package.json", r#"{"dependencies":{"@org/lib":"workspace:*"},"scripts":{"build":"never-evaluate"}}"#),
        ("lib/package.json", r#"{"name":"@org/lib","devDependencies":{"core":"file:../core"}}"#),
        ("core/package.json", r#"{"name":"core"}"#),
        ("unrelated/package.json", r#"{"name":"unrelated"}"#),
    ];

    const TYPESCRIPT: &[(&str, &str)] = &[
        ("ui/tsconfig.json", r#"{"references":[{"path":"../lib"},{"path":"../core"}]}"#),
        ("lib/tsconfig.json", r#"{"references":[{"path":"../core/tsconfig.json"}]}"#),
        ("core/tsconfig.json", r#"{"compilerOptions":{"composite":true}}"#),
        ("unrelated/tsconfig.json", r#"{}"#),
    ];

    const DOTNET: &[(&str, &str)] = &[
        ("ui/App.csproj", r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup>
            <ProjectReference
                Include="..\lib\Lib.csproj" />
        </ItemGroup></Project>"#),
        ("lib/Lib.csproj", r#"<Project><ItemGroup>
            <ProjectReference Include='../core/Core.csproj' />
        </ItemGroup></Project>"#),
        ("core/Core.csproj", r#"<Project />"#),
        ("unrelated/Other.csproj", r#"<Project />"#),
    ];

    const OUTSIDE: &[(&str, &str)] = &[
        ("app/package.json", r#"{"dependencies":{"core":"workspace:*"}}"#),
        ("package.json", r#"{"workspaces":["app"]}"#),
        ("outside/package.json", r#"{"name":"core"}"#),
    ];

    const UNKNOWN: &[(&str, &str)] = &[("mystery.build", r#""#)];

    const CYCLE: &[(&str, &str)] = &[
        ("a/tsconfig.json", r#"{"references":[{"path":"../b"}]}"#),
        ("b/tsconfig.json", r#"{"references":[{"path":"../a"}]}"#),
        ("other/tsconfig.json", r#"{}"#),
    ];

    const MIXED: &[(&str, &str)] = &[
        ("native/Cargo.toml", r#"[package]
name = "native""#),
        ("web/package.json", r#"{"name":"web"}"#),
        ("cli/Tool.csproj", r#"<Project />"#),
    ];

    fn check(files: &[(&str, &str)], path: &str, expected: &[&str], reason: Option<&str>) {
        let result = impact(files, &[path], true);
        assert_eq!(result["scope"], "full_project");
        assert_eq!(result["requirements"], json!(["full"]));
        assert_eq!(result["advisory_only"], true);
        assert_eq!(result["fallback"], reason.is_some(), "{result}");
        assert_eq!(result["reason"], json!(reason));
        assert_eq!(result["affected"], json!(expected));
        assert!(!result.to_string().contains("never-evaluate"));
    }

    #[test]
    fn shared_dependencies_propagate_to_consumers_only() {
        check(CARGO, "shared/src/lib.rs", &["api", "apps/ui", "shared"], None);
        check(CARGO, "shared-extra/lib.rs", &["shared-extra"], None);
        check(NODE, "core/index.js", &["core", "lib", "ui"], None);
        check(TYPESCRIPT, "core/index.ts", &["core", "lib", "ui"], None);
        check(DOTNET, "core/Value.cs", &["core", "lib", "ui"], None);
        check(DOTNET, "ui/Main.cs", &["ui"], None);
        let mut reversed = CARGO.to_vec();
        reversed.reverse();
        let changes = ["apps/ui/src/main.rs", "shared-extra/lib.rs"];
        let result = impact(&reversed, &changes, true);
        assert_eq!(result, impact(CARGO, &changes, true));
        assert_eq!(result["affected"], json!(["apps/ui", "shared-extra"]));
    }

    #[test]
    fn uncertainty_retains_every_known_root() {
        check(CYCLE, "a/index.ts", &["a", "b", "other"], Some("dependency cycle"));
        check(MIXED, "web/index.js", &["cli", "native", "web"], Some("mixed stacks"));
        check(CARGO, "Cargo.lock", &[".", "api", "apps/ui", "shared", "shared-extra"], Some("shared or unknown change"));
        check(TYPESCRIPT, "orphan/api.ts", &["core", "lib", "ui", "unrelated"], Some("unknown owner"));
        check(DOTNET, "core/types.g.cs", &["core", "lib", "ui", "unrelated"], Some("shared or unknown change"));
        check(NODE, ".github/workflows/build.yml", &[".", "core", "lib", "ui", "unrelated"], Some("shared or unknown change"));
        check(UNKNOWN, "lib.unknown", &[], Some("unknown manifest"));
        check(OUTSIDE, "app/api.ts", &[".", "app", "outside"], Some("unresolved local reference"));
        check(NODE, "orphan/api.ts", &[".", "core", "lib", "ui", "unrelated"], Some("shared or unknown change"));
        assert_eq!(impact(NODE, &["ui/api.ts"], false)["reason"], "incomplete snapshot");
        assert_eq!(impact(NODE, &[], true)["reason"], "unknown changes");
    }

    const REJECT: &[(&str, &str)] = &[
        ("a/Cargo.toml", r#"[package]
name = "a"
[dependencies]
x = { path = "../../outside" }"#),
        ("Cargo.toml", r#"[workspace]
members = ["pkg/*"]"#),
        ("Cargo.toml", r#"[package]
name = "a"
[dependencies]
missing = { workspace = true }"#),
        ("package.json", r#"{"dependencies":{"x":"workspace:*"}}"#),
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("package.json", r#"{"dependencies":{"x":"file:$ROOT/x"}}"#),
        ("tsconfig.json", r#"{"compilerOptions":{"paths":{"@lib/*":["../lib/*"]}}}"#),
        ("tsconfig.json", r#"{"references":[{"path":"/abs"}]}"#),
        ("tsconfig.json", r#"{"references":[{"path":"missing"}]}"#),
        ("App.csproj", r#"<Project><ItemGroup><ProjectReference Include="$(Base)\Lib.csproj" /></ItemGroup></Project>"#),
        ("App.csproj", r#"<Project><ItemGroup><ProjectReference Include="C:\Lib.csproj" /></ItemGroup></Project>"#),
        ("App.csproj", r#"<Project><ItemGroup><ProjectReference Include="*.csproj" /></ItemGroup></Project>"#),
        ("App.csproj", r#"<Project><ItemGroup><ProjectReference Include="Missing.csproj" /></ItemGroup></Project>"#),
        ("App.csproj", r#"<Project><ItemGroup Condition="false"><ProjectReference Include="Other.csproj" /></ItemGroup></Project>"#),
        ("App.csproj", r#"<!DOCTYPE x><Project />"#),
    ];

    #[test]
    fn unsafe_or_unresolved_references_never_create_edges() {
        for &bad in REJECT {
            let result = impact(&[bad], &["src/main.rs"], true);
            assert_eq!(result["fallback"], true, "{bad:?}");
            assert_eq!(result["edges"], json!([]));
            assert!(matches!(result["reason"].as_str(), Some(UNSAFE | UNSUPPORTED | UNRESOLVED)));
        }
        for path in ["../app", "/abs", "a//b", "a/../b", "C:/app", r"\\server\app", "app/*"] {
            assert_eq!(impact(NODE, &[path], true)["reason"], UNSAFE);
        }
        let duplicate = [
            ("a/package.json", r#"{"name":"x"}"#),
            ("b/package.json", r#"{"name":"x"}"#),
        ];
        assert_eq!(impact(&duplicate, &["a/app.js"], true)["reason"], AMBIGUOUS);
    }

    #[test]
    fn work_budgets_fail_broad() {
        let huge = " ".repeat(MAX_FILE_BYTES + 1);
        let files = [("package.json", huge.as_str())];
        assert_eq!(impact(&files, &[], true)["reason"], LIMIT);
        assert_eq!(impact(&[NODE[0]; MAX_FILES + 1], &[], true)["reason"], LIMIT);
        let paths: Vec<_> = (0..=MAX_BYTES / MAX_FILE_BYTES)
            .map(|i| format!("{i}/package.json"))
            .collect();
        let inputs: Vec<_> = paths.iter()
            .map(|p| (p.as_str(), &huge[..MAX_FILE_BYTES]))
            .collect();
        assert_eq!(impact(&inputs, &[], true)["reason"], LIMIT);
        let long = "x".repeat(MAX_PATH + 1);
        assert_eq!(impact(NODE, &[long.as_str()], true)["reason"], UNSAFE);
        assert_eq!(impact(NODE, &["ui/a.js"; MAX_CHANGES + 1], true)["reason"], LIMIT);
        let refs = vec![json!({"path":"../lib"}); MAX_REFS + 1];
        let doc = json!({"references":refs}).to_string();
        let files = [("ui/tsconfig.json", doc.as_str()), ("lib/tsconfig.json", "{}")];
        assert_eq!(impact(&files, &["lib/main.ts"], true)["reason"], LIMIT);
    }

    fn assert_fallback(report: &Value, roots: &[&str], reason: &str) {
        assert_eq!(report["fallback"], true);
        assert_eq!(report["reason"], reason);
        assert_eq!(report["roots"], json!(roots));
        assert_eq!(report["affected"], report["roots"]);
        assert_eq!(report["edges"], json!([]));
        assert_eq!(report["scope"], "full_project");
        assert_eq!(report["requirements"], json!(["full"]));
        assert_eq!(report["advisory_only"], true);
    }

    // Compare the entire report, including reason, roots and any leaked edges.
    fn fallback_permutations(
        files: [(&str, &str); 3],
        change: &str,
        roots: &[&str],
        reason: &str,
    ) {
        let report = impact(&files, &[change], true);
        assert_fallback(&report, roots, reason);
        for [i, j, k] in [[0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            let permuted = [files[i], files[j], files[k]];
            assert_eq!(impact(&permuted, &[change], true), report);
        }
    }

    const CHAIN: &[(&str, &str)] = &[
        ("app/tsconfig.json", r#"{"references":[{"path":"../ui"}]}"#),
        ("ui/tsconfig.json", r#"{"references":[{"path":"../lib"}]}"#),
        ("lib/tsconfig.json", r#"{"references":[{"path":"../core"}]}"#),
        ("other/tsconfig.json", "{}"),
        ("core/tsconfig.json", "{}"),
    ];
    const CHAIN_ROOTS: &[&str] = &["app", "core", "lib", "other", "ui"];

    #[test]
    fn impact_regression_indirect_change_and_source_move() {
        check(CHAIN, "core/value.ts", &["app", "core", "lib", "ui"], None);
        check(CHAIN, "lib/index.ts", &["app", "lib", "ui"], None);
        // Moving a source out of lib must still reach consumers of its old owner.
        let moved = impact(CHAIN, &["lib/value.ts", "other/value.ts"], true);
        assert_eq!(moved["fallback"], false, "{moved}");
        assert_eq!(moved["affected"], json!(["app", "lib", "other", "ui"]));
        assert_eq!(moved, impact(CHAIN, &["other/value.ts", "lib/value.ts"], true));
    }

    #[test]
    fn impact_regression_deleted_or_renamed_dependency() {
        // The post-change snapshot still has lib's old reference to core.
        let mut files = CHAIN.to_vec();
        files.retain(|(path, _)| *path != "core/tsconfig.json");
        let deleted = impact(&files, &["core/tsconfig.json"], true);
        assert_fallback(&deleted, &["app", "lib", "other", "ui"], UNRESOLVED);

        files.push(("moved/tsconfig.json", "{}"));
        let changes = ["core/tsconfig.json", "moved/tsconfig.json"];
        let renamed = impact(&files, &changes, true);
        let roots = ["app", "lib", "moved", "other", "ui"];
        assert_fallback(&renamed, &roots, UNRESOLVED);
        files.reverse();
        assert_eq!(renamed, impact(&files, &[changes[1], changes[0]], true));
    }

    #[test]
    fn impact_regression_cycle_outside_changed_component() {
        let mut files = CYCLE.to_vec();
        files.push(("consumer/tsconfig.json", r#"{"references":[{"path":"../other"}]}"#));
        // Even a fully processed component cannot supply a partial result.
        let report = impact(&files, &["other/index.ts"], true);
        assert_fallback(&report, &["a", "b", "consumer", "other"], "dependency cycle");
    }

    #[test]
    fn impact_regression_unknown_scope_discards_known_impact() {
        let known = "core/value.ts";
        for (unknown, reason) in [
            ("outside/value.ts", "unknown owner"),
            ("ui/tsconfig.json", "shared or unknown change"),
        ] {
            let report = impact(CHAIN, &[known, unknown], true);
            assert_fallback(&report, CHAIN_ROOTS, reason);
            assert_eq!(report, impact(CHAIN, &[unknown, known], true));
        }
        assert_fallback(&impact(CHAIN, &[known], false), CHAIN_ROOTS, "incomplete snapshot");
        assert_fallback(&impact(CHAIN, &[], true), CHAIN_ROOTS, "unknown changes");
    }

    #[test]
    fn impact_regression_nested_owners() {
        let dotnet = [
            ("app/Host.csproj", "<Project />"),
            ("app/lib/Lib.csproj", "<Project />"),
            ("apple/Apple.csproj", "<Project />"),
        ];
        fallback_permutations(dotnet, "app/lib/Value.cs", &["app", "app/lib", "apple"], AMBIGUOUS);
        check(&dotnet, "apple/Value.cs", &["apple"], None);

        let cargo = [
            ("Cargo.toml", "[package]\nname = 'parent'"),
            ("crates/lib/Cargo.toml", "[package]\nname = 'child'"),
            ("tools/Cargo.toml", "[package]\nname = 'tools'"),
        ];
        fallback_permutations(cargo, "crates/lib/src/lib.rs", &[".", "crates/lib", "tools"], AMBIGUOUS);

        let node = [
            ("package.json", r#"{"workspaces":["pkg"]}"#),
            ("pkg/package.json", "{}"),
            ("tsconfig.json", "{}"),
        ];
        fallback_permutations(node, "pkg/src/lib.ts", &[".", "pkg"], AMBIGUOUS);
        // Removing the parent compiler leaves a pure workspace aggregator.
        check(&node[..2], "pkg/src/lib.ts", &["pkg"], None);
    }

    #[test]
    fn impact_regression_duplicate_json_keys() {
        for manifest in [
            r#"{"dependencies":{"lib":"file:../a","lib":"file:../b"}}"#,
            r#"{"dependencies":{"lib":"file:../b","lib":"file:../a"}}"#,
            r#"{"dependencies":{"lib":"file:../a","l\u0069b":"file:../b"}}"#,
            r#"{"dependencies":{"lib":"file:../a"},"dependencies":{"lib":"file:../b"}}"#,
            r#"{"dependencies":{"lib":"file:../a","lib":"file:../a"}}"#,
        ] {
            let files = [
                ("app/package.json", manifest),
                ("a/package.json", "{}"),
                ("b/package.json", "{}"),
            ];
            fallback_permutations(files, "a/index.js", &["a", "app", "b"], AMBIGUOUS);
        }
        let mut ts = [
            ("app/tsconfig.json", r#"{"references":[{"path":"../a","p\u0061th":"../b"}]}"#),
            ("a/tsconfig.json", "{}"),
            ("b/tsconfig.json", "{}"),
        ];
        fallback_permutations(ts, "a/index.ts", &["a", "app", "b"], AMBIGUOUS);
        // Equal keys in separate objects and punctuation within escaped strings are valid.
        ts[0].1 = r#"{"note":"\"key\":\\","references":[{"path":"../a"},{"path":"../b"}]}"#;
        check(&ts, "b/main.ts", &["app", "b"], None);
    }

    #[test]
    fn impact_regression_failed_resolution_permutations() {
        let mut files = [
            ("a/tsconfig.json", r#"{"references":[{"path":"../b"}]}"#),
            ("b/tsconfig.json", "{}"),
            ("z/tsconfig.json", r#"{"references":[{"path":"../missing"}]}"#),
        ];
        let roots = ["a", "b", "z"];
        fallback_permutations(files, "b/index.ts", &roots, UNRESOLVED);

        // Two distinct errors. The first is selected by manifest path.
        files[1].1 = r#"{"references":[{"path":"../../escape"}]}"#;
        fallback_permutations(files, "b/index.ts", &roots, UNSAFE);

        // A failure inside one adapter must also discard its earlier edge.
        files[1].1 = "{}";
        files[2].1 = "{}";
        files[0].1 = r#"{"references":[{"path":"../b"},{"path":"../missing"}]}"#;
        fallback_permutations(files, "b/index.ts", &roots, UNRESOLVED);

        files[0].1 = r#"{"references":[{"path":"../b"}]}"#;
        let ok = impact(&files, &["b/index.ts"], true);
        assert_eq!(ok["edges"], json!([{"from":"a","to":"b"}]));
        let failed = impact(&files, &["orphan.ts", "b/package.json"], true);
        assert_eq!(failed, impact(&files, &["b/package.json", "orphan.ts"], true));
        assert_eq!(failed["edges"], json!([]));
        assert_eq!(failed["affected"], json!(roots));
    }

    const GO_WORK: &[(&str, &str)] = &[
        ("suite/go.work", r#"go 1.22
use (
    ./app
    ./api
    ./extra
)
replace (
    example.test/core/v2 => ../core
)"#),
        ("suite/app/go.mod", r#"module example.test/app
go 1.22
require example.test/api v1.0.0"#),
        ("suite/api/go.mod", r#"module example.test/api
require (
    example.test/core/v2 v2.0.0 // indirect
)"#),
        ("suite/extra/go.mod", r#"module example.test/extra"#),
        ("core/go.mod", r#"module example.test/core/v2"#),
    ];

    const GO_LOCAL: &[(&str, &str)] = &[
        ("client/go.mod", r#"module example.test/client
go 1.21.0
require example.test/lib v0.0.0
replace example.test/lib => ../lib
replace example.test/other => ../other"#),
        ("lib/go.mod", r#"module example.test/lib"#),
        ("other/go.mod", r#"module example.test/other"#),
    ];

    #[test]
    fn impact_go_workspace_transitive() {
        let changes = ["core/src/shared.go"];
        let report = impact(GO_WORK, &changes, true);
        assert_eq!(report["fallback"], false, "{report}");
        assert_eq!(report["affected"], json!(["core", "suite/api", "suite/app"]));
        assert_eq!(report["edges"], json!([
            {"from":"suite/api","to":"core"},
            {"from":"suite/app","to":"suite/api"}
        ]));
        assert_eq!(report["requirements"], json!(["full"]));
        assert_eq!(report["advisory_only"], true);
        let mut reversed = GO_WORK.to_vec();
        reversed.reverse();
        assert_eq!(report, impact(&reversed, &changes, true));
        check(GO_WORK, "suite/app/main.go", &["suite/app"], None);
        check(GO_WORK, "suite/extra/main.go", &["suite/extra"], None);

        let mut mismatch = GO_WORK.to_vec();
        mismatch[2].1 = "module example.test/api\nrequire example.test/core/v2 v1.0.0";
        let failed = impact(&mismatch, &changes, true);
        assert_eq!(failed["reason"], UNSUPPORTED);
        assert_eq!(failed["edges"], json!([]));
    }

    #[test]
    fn impact_go_local_replacements() {
        check(GO_LOCAL, "lib/code_test.go", &["client", "lib"], None);
        check(GO_LOCAL, "other/lib.go", &["other"], None);
        let files = [("go.work", "go 1.22\nuse ."), ("go.mod", "module example.test/app")];
        check(&files, "main.go", &["."], None);
    }

    #[test]
    fn impact_go_unresolved_replacements() {
        for (rule, reason) in [
            ("replace example.test/lib => ../missing", UNRESOLVED),
            ("replace example.test/lib => ../other", UNRESOLVED),
            ("replace example.test/lib => ../../outside", UNSAFE),
            ("replace example.test/lib => ../*", UNSAFE),
            ("replace example.test/lib => $ROOT/lib", UNSAFE),
            ("replace example.test/lib => example.test/new v1.0.0", UNSUPPORTED),
            ("replace example.test/lib v1.0.0 => ../lib", UNSUPPORTED),
        ] {
            // Even an unused replacement must resolve without ambiguity.
            let data = format!("module example.test/client\n{rule}");
            let files = [("client/go.mod", data.as_str()), GO_LOCAL[1], GO_LOCAL[2]];
            fallback_permutations(files, "lib/code.go", &["client", "lib", "other"], reason);
        }
        // A matching module name alone cannot link an unrelated checkout.
        let files = [
            ("go.work", "go 1.22\nuse ./client"),
            ("client/go.mod", "module example.test/client\nrequire example.test/lib v0.0.0"),
            GO_LOCAL[1],
        ];
        fallback_permutations(files, "lib/code.go", &[".", "client", "lib"], UNRESOLVED);
        let mut work = GO_WORK.to_vec();
        work[0].1 = "go 1.22\nuse ./app\nreplace example.test/api => ./missing";
        let failed = impact(&work, &["core/lib.go"], true);
        assert_eq!(failed["reason"], UNRESOLVED);
        assert_eq!(failed["edges"], json!([]));
    }

    #[test]
    fn impact_go_ambiguous_roots() {
        let duplicate = [GO_LOCAL[1], GO_LOCAL[2], ("copy/go.mod", "module example.test/lib")];
        fallback_permutations(duplicate, "lib/x.go", &["copy", "lib", "other"], AMBIGUOUS);
        let nested = [GO_LOCAL[1], GO_LOCAL[2], ("lib/sub/go.mod", "module example.test/sub")];
        fallback_permutations(nested, "lib/sub/x.go", &["lib", "lib/sub", "other"], AMBIGUOUS);
        let overlap = [
            ("go.work", "go 1.22\nuse ./lib"),
            ("suite/go.work", "go 1.22\nuse ../lib"),
            GO_LOCAL[1],
        ];
        fallback_permutations(overlap, "lib/x.go", &[".", "lib", "suite"], AMBIGUOUS);
        let conflict = [
            ("go.work", "go 1.22\nuse ./lib\nreplace example.test/lib => ./lib"),
            GO_LOCAL[1],
            GO_LOCAL[2],
        ];
        fallback_permutations(conflict, "lib/x.go", &[".", "lib", "other"], AMBIGUOUS);
    }

    #[test]
    fn impact_go_workspace_cycle() {
        let cycle = [
            ("go.work", r#"go 1.22
use ./a
use ./b"#),
            ("a/go.mod", r#"module example.test/a
require example.test/b v1.0.0"#),
            ("b/go.mod", r#"module example.test/b
require example.test/a v1.0.0"#),
        ];
        fallback_permutations(cycle, "a/x.go", &[".", "a", "b"], "dependency cycle");
    }

    #[test]
    fn impact_go_changed_manifests_and_limits() {
        for changed in ["suite/go.work", "suite/go.work.sum", "core/go.mod", "core/go.sum"] {
            let report = impact(GO_WORK, &[changed, "core/lib.go"], true);
            assert_eq!(report["reason"], "shared or unknown change", "{changed}");
            assert_eq!(report["affected"], report["roots"]);
            assert_eq!(report["edges"], json!([]));
            assert_eq!(report["scope"], "full_project");
            assert_eq!(report["requirements"], json!(["full"]));
        }
        let mut data = String::from("module example.test/app\nrequire (\n");
        for n in 0..=MAX_REFS {
            data.push_str(&format!("example.test/dep{n} v0.0.0\n"));
        }
        data.push(')');
        let files = [("go.mod", data.as_str())];
        assert_eq!(impact(&files, &["app.go"], true)["reason"], LIMIT);
    }
}
