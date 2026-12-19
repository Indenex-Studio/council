//! One live app-server process owns this evidence. Never reconstruct authority
//! from a saved card, request reason, model output or turn-wide diff.
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs::File;
use std::os::unix::{
    ffi::OsStrExt,
    fs::MetadataExt,
    io::{AsRawFd, FromRawFd},
};
use std::path::{Path, PathBuf};

mod managed;
pub(crate) mod policy;
pub(super) use managed::{Prepared, PublicationFailure};

#[derive(Clone, Debug, PartialEq)]
struct Identity(u64, u64, i64, i64);

// Walk from / with pinned directory descriptors. Never follow even an
// intermediate link. Only a missing suffix of a create is acceptable.
fn inspect(path: &Path, create: bool, directory: bool) -> Option<Vec<Identity>> {
    let mut parent = File::open("/").ok()?;
    let mut ids = Vec::new();
    let mut parts = path.strip_prefix("/").ok()?.iter().peekable();
    while let Some(part) = parts.next() {
        let name = CString::new(part.as_bytes()).ok()?;
        // SAFETY: parent and name live through openat. We take ownership
        // of the new descriptor only on success.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return (create
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound)
                .then_some(ids);
        }
        parent = unsafe { File::from_raw_fd(fd) };
        let m = parent.metadata().ok()?;
        if parts.peek().is_some() || directory {
            if !m.is_dir() {
                return None;
            }
            ids.push(Identity(m.dev(), m.ino(), 0, 0));
        } else {
            if create || !m.is_file() || m.nlink() != 1 {
                return None;
            }
            ids.push(Identity(m.dev(), m.ino(), m.ctime(), m.ctime_nsec()));
        }
    }
    Some(ids)
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Create,
    Edit,
}

#[derive(Debug, PartialEq)]
pub struct Change {
    pub path: PathBuf,
    pub action: Action,
    pub scratch: bool,
    pub diff: String,
}

/// Borrow only through Pending::verified immediately before a policy decision.
/// The timeline projection is deliberately not deserializable into this type.
#[derive(Debug, PartialEq)]
pub struct VerifiedOperation {
    pub root: PathBuf,
    pub changes: Vec<Change>,
    identities: Vec<Vec<Identity>>,
}

fn clean(s: &str) -> bool {
    !s.is_empty()
        && !s.contains(['\\', ':'])
        && !s.chars().any(char::is_control)
        && s.strip_prefix('/')
            .unwrap_or(s)
            .split('/')
            .all(|p| !matches!(p, "" | "." | ".."))
}

// Codex supplies raw contents for an add and a unified diff for an update.
// Require complete hunks, reject metadata, extra patches and deletion-only edits.
fn edit_diff(diff: &str) -> Option<()> {
    fn count(range: &str, sign: char) -> Option<usize> {
        let mut parts = range.strip_prefix(sign)?.split(',');
        parts.next()?.parse::<usize>().ok()?;
        let n = parts.next().unwrap_or("1").parse().ok()?;
        parts.next().is_none().then_some(n)
    }
    let mut lines = diff.lines().peekable();
    if lines.peek()?.starts_with("--- ") {
        lines.next()?;
        lines.next()?.strip_prefix("+++ ")?;
    }
    let mut added = false;
    let (mut old, mut new) = (0usize, 0usize);
    for line in lines {
        if let Some(header) = line.strip_prefix("@@ ") {
            if old != 0 || new != 0 {
                return None;
            }
            let (ranges, _) = header.split_once(" @@")?;
            let (left, right) = ranges.split_once(' ')?;
            old = count(left, '-')?;
            new = count(right, '+')?;
        } else if line != "\\ No newline at end of file" {
            match line.as_bytes().first()? {
                b'+' => {
                    new = new.checked_sub(1)?;
                    added |= !line[1..].trim().is_empty();
                }
                b'-' => old = old.checked_sub(1)?,
                b' ' => {
                    old = old.checked_sub(1)?;
                    new = new.checked_sub(1)?;
                }
                _ => return None,
            }
        }
    }
    (added && old == 0 && new == 0).then_some(())
}

fn verify(root: &Path, changes: &Value) -> Option<VerifiedOperation> {
    let mut op = VerifiedOperation {
        root: root.into(),
        changes: vec![],
        identities: vec![],
    };
    let mut seen = HashSet::new();
    let list = changes.as_array()?;
    if list.is_empty() || list.len() > 128 || changes.to_string().len() > 128 * 1024 {
        return None;
    }
    for c in list {
        let raw = c["path"].as_str()?;
        if !clean(raw)
            || c.as_object()?
                .keys()
                .any(|k| !matches!(k.as_str(), "path" | "pathUri" | "kind" | "diff"))
        {
            return None;
        }
        let path = root.join(raw);
        let relative = path.strip_prefix(root).ok()?;
        // The native path is authoritative. Compare the wire spelling before
        // any URI parser can silently normalize traversal or a foreign host.
        if !c["pathUri"].is_null() {
            let expected = tauri::Url::from_file_path(&path).ok()?;
            if c["pathUri"].as_str()? != expected.as_str() {
                return None;
            }
        }
        if relative.as_os_str().is_empty() || !seen.insert(path.clone()) {
            return None;
        }
        let scratch = relative.starts_with(super::WORKER_TMP);
        if relative == Path::new(super::WORKER_TMP) {
            return None;
        }
        for part in relative.iter() {
            let name = part.to_str()?.to_ascii_lowercase();
            if name.starts_with(".git")
                || name.starts_with(".env.")
                || name.starts_with("codex-bwrap-")
                || (name.starts_with(".council") && name != super::WORKER_TMP)
                || matches!(
                    name.as_str(),
                    ".codex"
                        | ".claude"
                        | ".council"
                        | ".agents"
                        | ".ssh"
                        | ".hg"
                        | ".svn"
                        | ".env"
                        | ".mcp.json"
                        | "agents.md"
                        | "agents.override.md"
                        | "coordination.md"
                        | "claude.md"
                        | "claude.local.md"
                        | ".npmrc"
                        | ".netrc"
                        | ".cargo"
                        | ".vscode"
                        | ".idea"
                )
            {
                return None;
            }
        }
        let kind = &c["kind"];
        if !kind["movePath"].is_null()
            || kind
                .as_object()?
                .keys()
                .any(|k| k != "type" && k != "movePath")
        {
            return None;
        }
        let diff = c["diff"].as_str()?;
        if diff.trim().is_empty() || diff.contains('\0') {
            return None;
        }
        let action = match kind["type"].as_str()? {
            "add" => Action::Create,
            "update" => {
                edit_diff(diff)?;
                Action::Edit
            }
            _ => return None,
        };
        let ids = inspect(&path, action == Action::Create, false)?;
        op.identities.push(ids);
        op.changes.push(Change {
            path,
            action,
            scratch,
            diff: diff.into(),
        });
    }
    Some(op)
}

struct Evidence {
    changes: Value,
    operation: Option<VerifiedOperation>,
    claimed: Option<(Value, Value)>,
}

#[derive(Default)]
pub struct Pending {
    root: Option<(PathBuf, Vec<Identity>)>,
    active: Option<(String, String)>,
    // A tombstone prevents a duplicate start from reviving consumed evidence.
    items: HashMap<String, Option<Evidence>>,
}

/// Thread and turn responses can embed the same patches as item notifications.
pub(super) fn contains_patch(v: &Value) -> bool {
    match v {
        Value::Array(values) => values.iter().any(contains_patch),
        Value::Object(fields) => {
            v["method"]
                .as_str()
                .is_some_and(|m| m.starts_with("item/fileChange/") || m == "turn/diff/updated")
                || matches!(v["type"].as_str(), Some("fileChange" | "file_change"))
                || fields.values().any(contains_patch)
        }
        _ => false,
    }
}

fn id(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.trim().is_empty())
}

impl Pending {
    /// Pass None for remote, cloud, seat, and read-only launches.
    pub fn new(root: Option<&Path>) -> Self {
        let root = root.and_then(|r| {
            if !clean(r.to_str()?) {
                return None;
            }
            Some((r.to_owned(), inspect(r, false, true)?))
        });
        Self {
            root,
            ..Self::default()
        }
    }

    pub fn turn(&mut self, thread: Option<&str>, turn: Option<&str>) {
        let active = thread
            .zip(turn)
            .filter(|(a, b)| !a.trim().is_empty() && !b.trim().is_empty())
            .map(|(a, b)| (a.to_owned(), b.to_owned()));
        if self.active != active {
            self.items.clear();
            self.active = active;
        }
    }

    fn matches(&self, p: &Value) -> bool {
        self.active.as_ref().is_some_and(|(t, u)| {
            id(&p["threadId"]) == Some(t.as_str()) && id(&p["turnId"]) == Some(u.as_str())
        })
    }

    fn check(&self, changes: &Value) -> Option<VerifiedOperation> {
        let (root, launch) = self.root.as_ref()?;
        let op = verify(root, changes)?;
        op.identities
            .iter()
            .all(|ids| ids.starts_with(launch))
            .then_some(op)
    }

    /// Return the affected item in the active scope so its persisted card
    /// can be retired in the same event-loop iteration as the live proof.
    pub fn observe<'a>(&mut self, v: &'a Value) -> Option<&'a str> {
        let p = &v["params"];
        if v.get("id").is_some() || !self.matches(p) {
            return None;
        }
        let item = &p["item"];
        match v["method"].as_str() {
            Some("item/started" | "item/completed") => {
                let key = id(&item["id"])?;
                let evidence = (v["method"] == "item/started"
                    && item["type"] == "fileChange"
                    && item["status"] == "inProgress"
                    && !self.items.contains_key(key))
                .then(|| Evidence {
                    operation: self.check(&item["changes"]),
                    changes: item["changes"].clone(),
                    claimed: None,
                });
                self.items.insert(key.into(), evidence);
                Some(key)
            }
            Some("item/fileChange/patchUpdated") => {
                let key = id(&p["itemId"])?;
                if let Some(Some(old)) = self.items.get(key) {
                    let next = old.claimed.is_none().then(|| Evidence {
                        operation: self.check(&p["changes"]),
                        changes: p["changes"].clone(),
                        claimed: None,
                    });
                    self.items.insert(key.into(), next);
                }
                Some(key)
            }
            _ => None,
        }
    }

    /// Projection for display. No fields are copied from the untrusted request into changes.
    pub fn claim(&mut self, req: &Value, p: &Value) -> Value {
        let mut card = json!({"verified":false,"changes":[]});
        if !self.matches(p) {
            return card;
        }
        let Some(key) = id(&p["itemId"]) else {
            return card;
        };
        let Some(Some(e)) = self.items.get_mut(key) else {
            return card;
        };
        if e.claimed.is_some() {
            self.items.insert(key.into(), None);
            return card;
        }
        e.claimed = Some((req.clone(), p.clone()));
        if !(req.is_i64() || req.is_u64() || id(req).is_some())
            || p.as_object().unwrap().keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "threadId" | "turnId" | "itemId" | "reason" | "grantRoot" | "startedAtMs"
                )
            })
            || (!p["startedAtMs"].is_null() && !p["startedAtMs"].is_u64())
            || !p["grantRoot"].is_null()
        {
            e.operation = None;
        }
        if let Some(op) = self.verified(req, p) {
            card["verified"] = json!(true);
            card["managed"] = json!(op.supported());
            card["root"] = json!(op.root);
            card["changes"] = self.items[key].as_ref().unwrap().changes.clone();
        } else if let Some(Some(e)) = self.items.get_mut(key) {
            e.operation = None;
        }
        card
    }

    pub fn resolve(&mut self, req: &Value) {
        for slot in self.items.values_mut() {
            if slot
                .as_ref()
                .and_then(|e| e.claimed.as_ref())
                .is_some_and(|(rpc, _)| rpc == req)
            {
                *slot = None;
            }
        }
    }

    /// A single terminal item in the ordered provider stream seals this
    /// specific proposal. A bare serverRequest/resolved is ambiguous.
    pub(super) fn declined(&self, req: &Value, p: &Value, frame: &Value) -> bool {
        let params = &frame["params"];
        let item = &params["item"];
        self.verified(req, p).is_some()
            && frame.get("id").is_none()
            && frame["method"] == "item/completed"
            && self.matches(params)
            && item["id"] == p["itemId"]
            && item["type"] == "fileChange"
            && item["status"] == "declined"
            && self
                .items
                .get(p["itemId"].as_str().unwrap_or_default())
                .and_then(Option::as_ref)
                .is_some_and(|e| item["changes"] == e.changes)
    }

    pub fn verified(&self, req: &Value, p: &Value) -> Option<&VerifiedOperation> {
        if !self.matches(p) {
            return None;
        }
        let e = self.items.get(id(&p["itemId"])?)?.as_ref()?;
        let (rpc, params) = e.claimed.as_ref()?;
        if rpc != req || params != p {
            return None;
        }
        let op = e.operation.as_ref()?;
        (self.check(&e.changes)? == *op).then_some(op)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};
    fn request() -> Value {
        json!({"threadId":"worker","turnId":"turn","itemId":"item"})
    }
    fn add(path: &str) -> Value {
        json!({"path":path,"kind":{"type":"add"},"diff":"hello\n"})
    }
    fn event(changes: Value) -> Value {
        json!({"method":"item/started","params":{"threadId":"worker","turnId":"turn","item":{"id":"item","type":"fileChange","status":"inProgress","changes":changes}}})
    }
    fn pending(root: Option<&Path>, changes: Value) -> Pending {
        let mut p = Pending::new(root);
        p.turn(Some("worker"), Some("turn"));
        p.observe(&event(changes));
        p
    }

    #[test]
    fn authoritative_files_never_become_approval_evidence() {
        let dir = tempfile::tempdir().unwrap();
        for prefix in ["", "docs/", "src/lib/", "tests/fixtures/deep/"] {
            fs::create_dir_all(dir.path().join(prefix)).unwrap();
            for name in [
                "COORDINATION.md",
                "AGENTS.override.md",
                "Agents.OVERRIDE.Md",
                "coordination.MD",
                "CLAUDE.md",
                "CLAUDE.local.md",
                "AGENTS.md",
            ] {
                let path = format!("{prefix}{name}");
                for kind in ["add", "update"] {
                    let mut change = add(&path);
                    if kind == "update" {
                        fs::write(dir.path().join(&path), "rules\n").unwrap();
                        change["kind"]["type"] = json!("update");
                        change["diff"] = json!("@@ -1 +1 @@\n-rules\n+replacement\n");
                    }
                    let changes = json!([change]);
                    assert!(verify(dir.path(), &changes).is_none(), "{kind} {path}");
                    let mut p = pending(Some(dir.path()), changes);
                    assert_eq!(
                        p.claim(&json!(1), &request()),
                        json!({"verified":false,"changes":[]})
                    );
                    assert!(p.verified(&json!(1), &request()).is_none());
                }
            }
        }
    }

    #[test]
    fn out_of_scope_changes_never_enter_cards_or_raw_logs() {
        let dir = tempfile::tempdir().unwrap();
        let changes = json!([add("docs/ok"), add("../sensitive")]);
        let mut p = pending(Some(dir.path()), changes.clone());
        assert_eq!(
            p.claim(&json!(1), &request()),
            json!({"verified":false, "changes":[]})
        );
        let msg = event(changes);
        assert!(contains_patch(&msg));
        assert!(contains_patch(
            &json!({"result":{"turn":{"items":[msg["params"]["item"]]}}})
        ));
        assert!(contains_patch(
            &json!({"method":"item/fileChange/requestApproval"})
        ));
        assert!(!contains_patch(
            &json!({"method":"item/started","params":{"item":{"type":"commandExecution"}}})
        ));
    }

    #[test]
    fn realistic_metadata_must_agree_with_the_native_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut change = add("docs/test case.md");
        let uri = format!("file://{}/docs/test%20case.md", root.display());
        change["pathUri"] = json!(uri);
        let mut req = request();
        req["startedAtMs"] = json!(1770073200123_i64);
        req["grantRoot"] = Value::Null;
        let mut p = pending(Some(root), json!([change]));
        assert_eq!(p.claim(&json!(99), &req)["verified"], true);
        assert!(p.verified(&json!(99), &req).is_some());
        for invalid in [
            json!("file:///outside"),
            json!("file://host/other"),
            json!(uri.replace("/docs/", "/other/../docs/")),
            json!(uri.replace("/docs/", "/other/%2e%2e/docs/")),
            json!(format!("{uri}?query")),
            json!(42),
        ] {
            change["pathUri"] = invalid;
            let mut p = pending(Some(root), json!([change]));
            assert_eq!(
                p.claim(&json!(99), &req),
                json!({"verified":false,"changes":[]})
            );
        }
        req["startedAtMs"] = json!("not a timestamp");
        let mut p = pending(Some(root), json!([add("doc")]));
        assert_eq!(
            p.claim(&json!(99), &req),
            json!({"verified":false,"changes":[]})
        );
    }

    #[test]
    fn mixed_patch_with_absolute_and_relative_targets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join("main.rs");
        fs::write(&file, "old\n").unwrap();
        let changes = json!([add("docs/readme"),add("tests/fixtures/case"),add(".council-tmp/report"),{"path":file,"kind":{"type":"update","movePath":null},"diff":"@@ -1 +1 @@\n-old\n+new\n"}]);
        let mut p = pending(Some(root), changes.clone());
        let card = p.claim(&json!("rpc"), &request());
        assert_eq!(card["changes"], changes);
        let op = p.verified(&json!("rpc"), &request()).unwrap();
        assert!(op.changes[2].scratch);
        assert_eq!(op.changes[3].action, Action::Edit);
        assert!(p.verified(&json!(1), &request()).is_none());
        fs::write(&file, "other").unwrap();
        assert!(p.verified(&json!("rpc"), &request()).is_none());
    }

    #[test]
    fn deny_missing_mismatched_stale_or_ambiguous_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let root = Some(dir.path());
        let changes = json!([add("doc")]);
        for field in [
            "threadId",
            "turnId",
            "itemId",
            "grantRoot",
            "changes",
            "command",
        ] {
            let mut p = pending(root, changes.clone());
            let mut r = request();
            r[field] = json!("other");
            assert_eq!(p.claim(&json!(1), &r)["verified"], false);
        }
        let mut p = pending(None, changes.clone());
        assert_eq!(p.claim(&json!(1), &request())["verified"], false);
        for method in [
            "item/completed",
            "item/started",
            "item/fileChange/patchUpdated",
        ] {
            let mut p = pending(root, changes.clone());
            assert_eq!(p.claim(&json!(1), &request())["verified"], true);
            let mut msg = event(changes.clone());
            msg["method"] = json!(method);
            msg["params"]["itemId"] = json!("item");
            p.observe(&msg);
            assert!(p.verified(&json!(1), &request()).is_none());
        }
        let mut p = pending(root, changes);
        p.turn(Some("worker"), Some("next"));
        p.turn(Some("worker"), Some("turn"));
        assert_eq!(p.claim(&json!(1), &request())["verified"], false);
    }

    #[test]
    fn rejects_whole_batch_for_unsafe_member() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        symlink(root, root.join("link")).unwrap();
        for path in [
            "../x",
            "sub/../x",
            "/etc/file",
            "a//b",
            "link/file",
            "link",
            "x/.git/config",
            ".codex/config.toml",
            ".council-tmp/../x",
            "device:/foo",
            "x\\y",
            "x\nz",
            "ok",
        ] {
            assert!(
                verify(root, &json!([add("ok"), add(path)])).is_none(),
                "{path}"
            );
        }
        for kind in [
            json!({"type":"delete"}),
            json!({"type":"update","movePath":"new"}),
            json!({"type":"chmod"}),
        ] {
            assert!(verify(root, &json!([{"path":"a","kind":kind,"diff":"-a"}])).is_none());
        }
        for changes in [
            json!([]),
            json!([{"path":"x","kind":{"type":"add"}}]),
            json!([{"path":"x","kind":{"type":"add"},"diff":""}]),
        ] {
            assert!(verify(root, &changes).is_none());
        }
    }

    #[test]
    fn complete_edits_only_and_remote_paths_fail_closed() {
        for diff in [
            "@@ -1 +0,0 @@\n-gone\n",
            "@@ -1 +1 @@\n+partial",
            "old mode 100644\nnew mode 100755\n",
            "@@ invalid\n+foo",
            "untrusted\n@@ -0,0 +1 @@\n+content",
        ] {
            assert!(edit_diff(diff).is_none(), "{diff}");
        }
        assert!(edit_diff("@@ -1,2 +1,2 @@\n a\n-b\n+c\n@@ -5 +5 @@\n-d\n+e\n").is_some());
        let mut remote = pending(Some(Path::new("@host:/work")), json!([add("/work/doc")]));
        assert_eq!(remote.claim(&json!("a"), &request())["verified"], false);
    }

    #[test]
    fn exact_claim_expires_on_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = pending(Some(dir.path()), json!([add("doc")]));
        let rpc = json!("r");
        assert_eq!(p.claim(&rpc, &request())["verified"], true);
        let mut altered = request();
        altered["grantRoot"] = json!("/");
        assert!(p.verified(&rpc, &altered).is_none());
        p.resolve(&rpc);
        assert!(p.verified(&rpc, &request()).is_none());
    }

    #[test]
    fn rejects_replay_hardlinks_and_swapped_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("work");
        fs::create_dir(&root).unwrap();
        let file = root.join("source");
        fs::write(&file, "old").unwrap();
        fs::hard_link(&file, dir.path().join("outside")).unwrap();
        assert!(verify(
            &root,
            &json!([{"path":file,"kind":{"type":"update"},"diff":"@@ -1 +1 @@\n-old\n+new\n"}])
        )
        .is_none());
        let mut p = pending(Some(&root), json!([add("new")]));
        assert_eq!(p.claim(&json!(1), &request())["verified"], true);
        assert_eq!(p.claim(&json!(2), &request())["verified"], false);
        assert!(p.verified(&json!(1), &request()).is_none());
        let mut p = pending(Some(&root), json!([add("new")]));
        fs::rename(&root, dir.path().join("previous")).unwrap();
        fs::create_dir(&root).unwrap();
        assert_eq!(p.claim(&json!(1), &request())["verified"], false);
    }

    #[test]
    fn rechecks_parent_and_create_target_after_claim() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sub = root.join("sub");
        fs::create_dir(&sub).unwrap();
        let mut p = pending(Some(root), json!([add("sub/out")]));
        assert_eq!(p.claim(&json!(1), &request())["verified"], true);
        fs::rename(&sub, root.join("old")).unwrap();
        symlink(root, &sub).unwrap();
        assert!(p.verified(&json!(1), &request()).is_none());
        let mut p = pending(Some(root), json!([add("new")]));
        assert_eq!(p.claim(&json!(1), &request())["verified"], true);
        fs::write(root.join("new"), "already exists").unwrap();
        assert!(p.verified(&json!(1), &request()).is_none());
    }
}
