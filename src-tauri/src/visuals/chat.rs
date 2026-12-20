//! History images are readable only through the row that displays them. A
//! visual and a paste use separate stores, even if their IDs happen to match.

use super::{max_bytes, sniff, AppState, IMAGE_TYPES, MAX_PASTE_BYTES};
use std::ffi::CString;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum ImageScope {
    Chat {
        chat_id: String,
        project_id: Option<String>,
        generation: i64,
        message_id: String,
    },
    Item {
        project_id: String,
        thread_id: String,
        item_id: String,
    },
    Decision {
        project_id: String,
        decision_id: String,
    },
}

#[derive(PartialEq)]
enum Source {
    Paste,
    Shared { project: String, file: String, mime: String },
}

fn canonical_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id)
}

fn shared(st: &AppState, id: &str, project: &str, thread: &str, mime: Option<&serde_json::Value>) -> Option<Source> {
    let v = st.store.visual(id).ok()?;
    let (ext, _) = IMAGE_TYPES.into_iter().find(|(_, m)| *m == v.mime.as_str())?;
    let file = format!("{id}.{ext}");
    if !canonical_id(project) || v.project_id != project || v.thread_id.as_deref() != Some(thread)
        || v.file != file || mime.is_some_and(|m| !m.is_null() && m.as_str() != Some(v.mime.as_str()))
    {
        return None;
    }
    Some(Source::Shared { project: v.project_id, file, mime: v.mime })
}

fn source(st: &AppState, id: &str, scope: &ImageScope) -> Option<Source> {
    match scope {
        ImageScope::Chat { chat_id, project_id, generation, message_id } => {
            let m = st.store.message(message_id).ok()?;
            let c = st.store.check_chat_project(chat_id, project_id.as_deref(), *generation).ok()?;
            (matches!(c.kind.as_str(), "ask" | "group") && m.chat_id == c.id && m.speaker == "user"
                && m.images.iter().any(|i| i == id)).then_some(Source::Paste)
        }
        ImageScope::Item { project_id, thread_id, item_id } => {
            let item = st.store.item(item_id).ok()?;
            if item.thread_id != *thread_id || st.store.thread(thread_id).ok()?.project_id != *project_id {
                return None;
            }
            let data = item.data?;
            match item.kind.as_str() {
                "user" => data["images"].as_array()?.iter()
                    .any(|i| i.as_str() == Some(id)).then_some(Source::Paste),
                "image" if data["visual"].as_str() == Some(id) =>
                    shared(st, id, project_id, thread_id, data.get("mime")),
                _ => None,
            }
        }
        ImageScope::Decision { project_id, decision_id } => {
            let d = st.store.decision(decision_id).ok()?;
            // The requesting seat can be the coordinator. The images belong to the worker.
            let worker = d.signoff_for.as_deref()?;
            if d.project_id != *project_id || !d.images.iter().any(|i| i == id)
                || st.store.thread(worker).ok()?.project_id != *project_id
            {
                return None;
            }
            shared(st, id, project_id, worker, None)
        }
    }
}

// Pin each directory while opening its child. Checking a path for symlinks
// before reopening it by name would allow a directory swap between the two.
fn child(dir: &File, name: &str, flags: i32) -> Option<File> {
    if name.contains('/') || matches!(name, "" | "." | "..") {
        return None;
    }
    let name = CString::new(name).ok()?;
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | flags;
    // SAFETY: dir and the NUL-terminated name outlive openat. A nonnegative
    // return value is a new descriptor, transferred exactly once to File.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
    (fd >= 0).then(|| unsafe { File::from_raw_fd(fd) })
}

pub fn read_chat_image(st: &AppState, id: &str, scope: &ImageScope) -> Option<(Vec<u8>, String)> {
    if !canonical_id(id) {
        return None;
    }
    let authorized = source(st, id, scope)?;
    let data = File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&st.paths.data).ok()?;
    let (file, mime, limit) = match &authorized {
        Source::Paste => {
            let dir = child(&data, "chat-images", libc::O_DIRECTORY)?;
            IMAGE_TYPES.into_iter().find_map(|(ext, mime)| {
                let file = child(&dir, &format!("{id}.{ext}"), libc::O_NONBLOCK)?;
                Some((file, mime, MAX_PASTE_BYTES))
            })?
        }
        Source::Shared { project, file, mime } => {
            let projects = child(&data, "projects", libc::O_DIRECTORY)?;
            let project = child(&projects, project, libc::O_DIRECTORY)?;
            let dir = child(&project, "visuals", libc::O_DIRECTORY)?;
            (child(&dir, file, libc::O_NONBLOCK)?, mime.as_str(), max_bytes(mime))
        }
    };
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(meta.len() + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != meta.len() || sniff(&bytes[..bytes.len().min(64)])?.0 != mime {
        return None;
    }
    // A relink, deletion or edit during the read must invalidate the response.
    (source(st, id, scope)? == authorized).then(|| (bytes, mime.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NewMessage, ProjectInput, Store};
    use crate::visuals::{add_chat_image, locate, share};
    use serde_json::json;
    use std::fs;

    const GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";

    fn fixture() -> (tempfile::TempDir, AppState, String) {
        let tmp = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::under(tmp.path());
        paths.ensure().unwrap();
        fs::create_dir(&paths.home).unwrap();
        let st = AppState::new(paths, Store::in_memory().unwrap(), Default::default());
        let p = st.store.create_project(&ProjectInput {
            name: "Project".into(), short: "p".into(), ..Default::default()
        }).unwrap();
        (tmp, st, p.id)
    }

    fn scope(json: serde_json::Value) -> ImageScope {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn ask_and_group_reads_follow_message_and_current_project_association() {
        let (_tmp, st, p) = fixture();
        let (id, _) = add_chat_image(&st, GIF).unwrap();
        let (other, _) = add_chat_image(&st, GIF).unwrap();
        let a = st.store.create_chat("ask", "A").unwrap();
        let b = st.store.create_chat("group", "B").unwrap();
        let m = st.store.add_message_with_images(NewMessage {
            chat_id: &a.id, seat_id: None, speaker: "user", label: "", text: "", status: "done", exchange: 0,
        }, std::slice::from_ref(&id)).unwrap();
        let read = |image: &str, chat: &str, project: Option<&str>, generation: i64| {
            read_chat_image(&st, image, &scope(json!({
                "kind": "chat", "chatId": chat, "messageId": m.id, "projectId": project, "generation": generation
            })))
        };
        assert_eq!(read(&id, &a.id, None, 0), Some((GIF.to_vec(), "image/gif".into())));
        assert!(read(&id, &b.id, None, 0).is_none());
        assert!(read(&other, &a.id, None, 0).is_none());
        assert!(locate(&st, &format!("/{id}")).is_none());
        st.store.set_chat_kind(&a.id, "group").unwrap();
        st.store.set_chat_project_opt(&a.id, Some(&p), None, 0).unwrap();
        assert!(read(&id, &a.id, Some(&p), 1).is_some());
        assert!(read(&id, &a.id, None, 1).is_none());
        st.store.set_chat_project_opt(&a.id, None, Some(&p), 1).unwrap();
        assert!(read(&id, &a.id, None, 0).is_none());
        assert!(read(&id, &a.id, None, 2).is_some());
    }

    #[test]
    fn worker_shares_and_signoff_require_the_recorded_project_thread_and_image() {
        let (_tmp, st, p) = fixture();
        let thread = |kind: &str| st.store.create_thread_kind(
            &p, kind, "task", "codex", "account", None, "read_only", "user", kind,
        ).unwrap().id;
        let worker = thread("worker");
        let seat = thread("coordinator");
        let path = st.paths.home.join("synthetic #1 %.gif");
        fs::write(&path, GIF).unwrap();
        let v = share(&st, &p, Some(&worker), &path, "progress", "", "Worker", "codex").unwrap();
        let item = |thread: &str, kind: &str| st.store.add_item(
            thread, kind, "", "", Some(&json!({"visual": v.id, "mime": v.mime})), None, None,
        ).unwrap().id;
        let read = |project: &str, thread: &str, row: &str| read_chat_image(&st, &v.id, &scope(json!({
            "kind": "item", "projectId": project, "threadId": thread, "itemId": row
        })));
        let row = item(&worker, "image");
        assert_eq!(read(&p, &worker, &row), Some((GIF.to_vec(), v.mime.clone())));
        let legacy = st.store.add_item(&worker, "image", "", "", Some(&json!({"visual": v.id, "mime": null})), None, None).unwrap();
        assert!(read(&p, &worker, &legacy.id).is_some());
        assert!(read(&p, &seat, &row).is_none());
        assert!(read(&p, &seat, &item(&seat, "image")).is_none());
        assert!(read(&p, &worker, &item(&worker, "note")).is_none());
        let other = uuid::Uuid::new_v4().to_string();
        assert!(read(&other, &worker, &row).is_none());

        let d = st.store.request_signoff(&p, &seat, "Lead", "Review?", std::slice::from_ref(&v.id),
            &worker, &"a".repeat(40)).unwrap();
        let decision = |project: &str| scope(json!({
            "kind": "decision", "projectId": project, "decisionId": d.id
        }));
        assert!(read_chat_image(&st, &v.id, &decision(&p)).is_some());
        assert!(read_chat_image(&st, &v.id, &decision(&other)).is_none());
        let unlisted = share(&st, &p, Some(&worker), &path, "progress", "", "Worker", "codex").unwrap();
        assert!(read_chat_image(&st, &unlisted.id, &decision(&p)).is_none());
        st.store.conn().execute("UPDATE visuals SET file='../outside.gif' WHERE id=?1", [&v.id]).unwrap();
        assert!(read(&p, &worker, &row).is_none());
    }

    #[test]
    fn historical_pastes_reject_missing_oversized_mismatched_and_linked_files() {
        let (tmp, st, project_id) = fixture();
        let (id, path) = add_chat_image(&st, GIF).unwrap();
        let thread_id = st.store.create_thread_kind(&project_id, "Lead", "task", "codex", "account",
            None, "read_only", "user", "coordinator").unwrap().id;
        let data = json!({"images": [id], "chat": "legacy"});
        let item_id = st.store.add_item(&thread_id, "user", "", "", Some(&data), None, None).unwrap().id;
        let scope = ImageScope::Item { project_id, thread_id, item_id };
        let read = || read_chat_image(&st, &id, &scope);
        assert!(read().is_some());
        assert!(read_chat_image(&st, "../outside", &scope).is_none());
        fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        assert!(read().is_none());
        fs::write(&path, GIF).unwrap();
        File::options().write(true).open(&path).unwrap().set_len(MAX_PASTE_BYTES + 1).unwrap();
        assert!(read().is_none());
        fs::write(&path, GIF).unwrap();
        let outside = tmp.path().join("outside");
        fs::rename(&path, &outside).unwrap();
        assert!(read().is_none());
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert!(read().is_none());
        fs::rename(&outside, &path).unwrap();
        assert!(read().is_some());
        let dir = path.parent().unwrap();
        fs::rename(dir, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, dir).unwrap();
        assert!(read().is_none());
    }
}
