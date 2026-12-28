//! Where a graphical worker commits its images.
//!
//! Every graphical worker used to be sent to the same `.council/visuals/`. Its coordinator then
//! declared that folder in `files`, as it is asked to for everything a worker writes, so any two of
//! them conflicted. One that lost its connection kept the folder for a day, and no graphical work
//! started meanwhile, not even work that named a folder inside it. Each worker now has a folder of
//! its own there, and the shared one in a graphical worker's `files` stands for that folder.
//!
//! This is decided when a reservation is read. Saved assignments and queue entries stay as they
//! are, because their revision covers `files`: rewriting them would void queued work.
use crate::{orchestration::planner, store::Thread};
use serde_json::{json, Value};

/// The folder all of them share. Naming it reserves all of it only for work that isn't graphical,
/// such as moving old images. Graphical work that needs every worker's images declares `.council`.
pub(crate) const SHARED: &str = ".council/visuals";

/// The folder of the worker with this id. The id never changes and is never used again. A thread
/// number is (after its worker was removed), and several workers may have the same title.
pub(crate) fn folder(id: &str) -> String {
    format!("{SHARED}/{id}")
}

/// This worker's own folder, if it is graphical work that writes.
pub(crate) fn of(t: &Thread) -> Option<String> {
    (t.kind == "worker" && t.visual && t.profile != "read_only").then(|| folder(&t.id))
}

/// Rewrite the `files` a graphical writer declared to what it writes. A cloud worker is always told
/// to commit its images, so its folder counts even when nobody declared it: other work that
/// reserves all of [`SHARED`] still excludes it. Declaring nothing keeps its own meaning.
pub(crate) fn scope(files: &mut Value, id: &str, cloud: bool) {
    let Some(list) = files.as_array_mut().filter(|l| !l.is_empty()) else { return };
    let own = json!(folder(id));
    for f in list.iter_mut() {
        if f.as_str().and_then(|f| planner::canonical(f).ok()).is_some_and(|f| f == SHARED) {
            *f = own.clone();
        }
    }
    if cloud && !list.contains(&own) {
        list.push(own);
    }
}

/// [`scope`] for the saved facts of a worker.
pub(crate) fn scope_facts(facts: &mut Value, t: &Thread) {
    if of(t).is_some() && facts["files"].is_array() {
        scope(&mut facts["files"], &t.id, t.cloud);
    }
}

/// [`scope`] for a queue entry's facts, which say themselves whether the work is graphical. It may
/// be all that is left of a removed worker.
pub(crate) fn scope_entry(facts: &mut Value, id: &str, cloud: bool) {
    if facts["visual"] == true && facts["files"].is_array() {
        scope(&mut facts["files"], id, cloud);
    }
}

/// What a session that was already under way is told with its next message: it may have been
/// started when everyone used the shared folder. Images that are already committed stay, because
/// moving them makes a new commit, and the user's approval is for the old one.
pub(super) fn reminder(t: &Thread) -> Option<String> {
    of(t).map(|own| format!("[Council] Commit new images under `{own}/`, not elsewhere in `{SHARED}/`. Leave images you already committed where they are."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scoped(files: Value, cloud: bool) -> Value {
        let mut files = files;
        scope(&mut files, "w1", cloud);
        files
    }

    #[test]
    fn only_the_shared_folder_itself_becomes_the_workers_own() {
        let own = ".council/visuals/w1";
        for shared in [".council/visuals", ".council/visuals/", "./.council//visuals/**", ".council\\visuals", ".council/x/../visuals"] {
            assert_eq!(scoped(json!([shared, "src/login"]), true), json!([own, "src/login"]), "{shared}");
            assert_eq!(scoped(json!([shared]), false), json!([own]), "{shared}");
        }
        // Everything else that was declared stays declared.
        for kept in [".", ".council", ".council/visuals/login", ".council/visuals/concept.png", ".council/visuals2", "assets/.council/visuals"] {
            assert_eq!(scoped(json!([kept]), true), json!([kept, own]), "{kept}");
            assert_eq!(scoped(json!([kept]), false), json!([kept]), "{kept}");
        }
        for none in [json!([]), Value::Null] {
            assert_eq!(scoped(none.clone(), true), none);
        }
    }
}
