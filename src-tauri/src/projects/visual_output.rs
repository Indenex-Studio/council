//! Where a graphical worker commits its images.
//!
//! Every graphical worker used to be sent to the same `.council/visuals/`. Its coordinator then
//! declared that folder in `files`, as it is asked to for everything a worker writes, so any two of
//! them conflicted. One that lost its connection kept the folder for a day, and no graphical work
//! started meanwhile, not even work that named a folder inside it. Each cloud worker now has a
//! folder of its own there, and the plain `.council/visuals` in its `files` stands for that folder.
//! With nothing else in `files` it says that the worker writes only images.
//!
//! Owning every worker's images takes a declaration that nobody makes for screenshots:
//! `.council/visuals/**` ([`EVERY`]), or a parent. Those stay as they are, and so does whatever a
//! worker on a computer declares: it is never sent to that folder, so naming it was a choice.
//!
//! This is decided when a reservation is read. Saved assignments and queue entries stay as they
//! are, because their revision covers `files`: rewriting them would void queued work.
use crate::{orchestration::planner, store::Thread};
use serde_json::{json, Value};

/// The folder all of them share.
pub(crate) const SHARED: &str = ".council/visuals";
/// All of it, on purpose, for graphical cloud work too. The planner reads both as the same folder.
#[cfg(test)]
pub(crate) const EVERY: &str = ".council/visuals/**";

/// The folder of the worker with this id. The id never changes and is never used again. A thread
/// number is (after its worker was removed), and several workers may have the same title.
pub(crate) fn folder(id: &str) -> String {
    format!("{SHARED}/{id}")
}

/// This worker's own folder, if it is one that is told to commit its images.
pub(crate) fn of(t: &Thread) -> Option<String> {
    (t.kind == "worker" && t.cloud && t.visual && t.profile != "read_only").then(|| folder(&t.id))
}

/// Whether this declared path is the shared folder as screenshots bring it up, not [`EVERY`].
fn screenshots(path: &str) -> bool {
    !path.ends_with('*') && planner::canonical(path).is_ok_and(|p| p == SHARED)
}

/// Rewrite the `files` a graphical cloud writer declared to what it writes. Its folder counts even
/// when nobody declared it, because its brief sends it there: work that reserves all of [`SHARED`]
/// excludes it. Declaring nothing at all keeps its own meaning, the whole project.
fn scope(files: &mut Value, id: &str) {
    let Some(list) = files.as_array_mut().filter(|l| !l.is_empty()) else { return };
    let own = json!(folder(id));
    for f in list.iter_mut().filter(|f| f.as_str().is_some_and(screenshots)) {
        *f = own.clone();
    }
    if !list.contains(&own) {
        list.push(own);
    }
}

/// [`scope`] for the saved facts of a worker.
pub(crate) fn scope_facts(facts: &mut Value, t: &Thread) {
    if of(t).is_some() && facts["files"].is_array() {
        scope(&mut facts["files"], &t.id);
    }
}

/// [`scope`] for a cloud worker's queue entry, which says itself whether the work is graphical. It
/// may be all that is left of a removed worker.
pub(crate) fn scope_entry(facts: &mut Value, id: &str) {
    if facts["visual"] == true && facts["files"].is_array() {
        scope(&mut facts["files"], id);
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

    fn scoped(mut files: Value) -> Value {
        scope(&mut files, "w1");
        files
    }

    #[test]
    fn only_the_plain_shared_folder_becomes_the_workers_own() {
        let own = ".council/visuals/w1";
        for plain in [".council/visuals", ".council/visuals/", "./.council//visuals", ".council\\visuals", ".council/x/../visuals"] {
            assert_eq!(scoped(json!([plain, "src/login"])), json!([own, "src/login"]), "{plain}");
            assert_eq!(scoped(json!([plain])), json!([own]), "{plain}: only images");
        }
        // Everything else that was declared stays declared.
        for kept in [EVERY, "./.council/visuals/**", ".council\\visuals\\**", ".", ".council", ".council/visuals/login", ".council/visuals/concept.png", ".council/visuals2", "assets/.council/visuals"] {
            assert_eq!(scoped(json!([kept])), json!([kept, own]), "{kept}");
        }
        for none in [json!([]), Value::Null] {
            assert_eq!(scoped(none.clone()), none);
        }
    }
}
