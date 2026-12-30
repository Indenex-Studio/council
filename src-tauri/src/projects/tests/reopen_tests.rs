//! Late corrections: a finished cloud worker gets more work on its own branch, and a new cloud
//! worker can start from a branch that another one left.
use super::cloud_autopilot_tests::*;
use super::overflow_tests::overflow_fixture;
use super::*;
use crate::projects::{autopilot, auto_publish, claude_cloud};
use std::{fs, path::Path};

fn grant(project: &str) -> crate::mcp::Grant {
    crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: project.into(), thread_id: "fixture".into() }
}

async fn tool(st: &Arc<AppState>, project: &str, name: &str, args: serde_json::Value) -> Result<String> {
    crate::mcp::tools::call(st, &grant(project), name, &args).await
}

fn status(st: &AppState, t: &Thread) -> String {
    st.store.thread(&t.id).unwrap().status
}

/// The session pushes a commit that answers message `turn`, and one review passes it.
async fn push_and_pass(root: &Path, st: &Arc<AppState>, sink: &Sink, t: &Thread, commit: &str, turn: i64) {
    let head = commit.repeat(40);
    fs::write(root.join("head"), &head).unwrap();
    fs::write(root.join("message"), claude_cloud::done_line(t, turn)).unwrap();
    let before: Vec<String> = reviewers(st, t).into_iter().map(|r| r.id).collect();
    minutes_pass(st, t, 1);
    autopilot::advance(st, sink, &t.id).await;
    let r = reviewers(st, t).into_iter().find(|r| !before.contains(&r.id)).expect("a review of the new commit");
    cloud_verdict(st, sink, &r, &head, true).await;
    minutes_pass(st, t, 1);
    autopilot::advance(st, sink, &t.id).await;
    eventually("the worker to be done", || status(st, t) == "done").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_opens_a_finished_web_worker_on_its_branch_and_it_finishes_again() {
    let (d, st, sink, t) = claude_fixture().await;
    let root = d.path();
    push_and_pass(root, &st, &sink, &t, "c", 0).await;
    auto_publish::set_not_needed(&st.store, &t.id).unwrap();

    let reply = tool(&st, &t.project_id, "message_worker", json!({"id": t.id, "text": "Also handle empty saves"})).await.unwrap();
    assert!(reply.contains("Opened thread") && reply.contains(t.branch.as_deref().unwrap()), "{reply}");
    let now = st.store.thread(&t.id).unwrap();
    assert_eq!((now.status.as_str(), &now.session_id, &now.branch), ("cloud_pending", &t.session_id, &t.branch));
    assert!(fs::read_to_string(root.join("followups")).unwrap().contains("Also handle empty saves"));
    assert_eq!(fs::read_to_string(root.join("launches")).unwrap().lines().count(), 1, "the same session, not a new one");
    assert!(!auto_publish::not_needed(&st.store, &t.id).unwrap());

    // The commit that passed before the message doesn't finish it.
    minutes_pass(&st, &t, 1);
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(status(&st, &t), "cloud_pending");
    push_and_pass(root, &st, &sink, &t, "d", 1).await;

    // One that needs no new commit is finished again at the same one.
    tool(&st, &t.project_id, "message_worker", json!({"id": t.id, "text": "Is the save atomic?"})).await.unwrap();
    assert_eq!(status(&st, &t), "cloud_pending");
    fs::write(root.join("head"), "e".repeat(40)).unwrap();
    push_and_pass(root, &st, &sink, &t, "e", 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_go_on_stays_finished() {
    let (d, st, sink, t) = claude_fixture().await;
    let root = d.path();
    push_and_pass(root, &st, &sink, &t, "c", 0).await;
    let refused = |text: &'static str| {
        let (st, t) = (st.clone(), t.clone());
        async move {
            let e = tool(&st, &t.project_id, "message_worker", json!({"id": t.id, "text": "More"})).await.unwrap_err();
            assert!(format!("{e:#}").contains(text), "{e:#}");
            assert_eq!(status(&st, &t), "done");
        }
    };
    // Council's own words open nothing.
    assert!(send(st.clone(), sink.clone(), &t.id, "ping", "Council").await.is_err());
    assert_eq!(status(&st, &t), "done");
    // Its branch is gone, as after a merge.
    fs::rename(root.join("head"), root.join("kept")).unwrap();
    refused("no longer on its branch").await;
    fs::rename(root.join("kept"), root.join("head")).unwrap();
    let url = "https://github.com/org/demo/pull/7";
    st.store.conn().execute("UPDATE threads SET pr_url=?2 WHERE id=?1", [&t.id, &url.to_string()]).unwrap();
    fs::write(root.join("created"), t.branch.as_deref().unwrap()).unwrap();
    fs::write(root.join("race"), "").unwrap();
    fs::write(root.join("merged"), "").unwrap();
    refused("already merged").await;
    assert!(!root.join("followups").exists());
    fs::remove_file(root.join("merged")).unwrap();
    // Another writer has its files now.
    let busy = st.store.create_thread(&t.project_id, "Busy", "x", "codex", "a", None, "edit_in_worktree", "user").unwrap();
    crate::orchestration::dispatch::attach(&st.store, &busy, &json!({"files": ["src"]})).unwrap();
    st.store.set_thread_status(&busy.id, "working", None).unwrap();
    refused("stays finished for now").await;
    st.store.set_thread_status(&busy.id, "done", None).unwrap();
    tool(&st, &t.project_id, "message_worker", json!({"id": t.id, "text": "More"})).await.unwrap();
    assert_eq!(status(&st, &t), "cloud_pending");
}

/// Its recorded result goes too, so that work waiting for it doesn't start on the old one.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_opens_a_finished_codex_task_and_its_result_no_longer_stands() {
    let (_d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    st.settings.write().unwrap().codex_path = fake("fake_codex_cloud.sh");
    st.settings.write().unwrap().github_enabled = false;
    fake_launcher(&cloud::launcher_dir(&st, &t.project_id, "org/demo", "main"));
    let c = || st.store.conn();
    enable_handoffs(&st, &t);
    let attempt = 1;
    let stored = st.store.thread(&t.id).unwrap();
    let revision = crate::optimization::notices::identity(&c(), &stored).unwrap().0;
    let definition = json!({"project": t.project_id, "id": t.id, "owner": t.account_id, "next_action": "x", "input_revision": revision, "dependencies": [], "facts": {}});
    c().execute("INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts) VALUES(?1,?2,?3,?4,'done',1)", rusqlite::params![t.project_id, t.id, definition.to_string(), attempt]).unwrap();
    c().execute("INSERT INTO optimization_dispatch(id,project,revision,attempt,generation) VALUES(?1,?2,?3,?4,?5)", rusqlite::params![t.id, t.project_id, revision, attempt, t.generation]).unwrap();
    c().execute("INSERT INTO optimization_result(id,project,owner,attempt,generation,revision,sha) VALUES(?1,?2,?3,?4,?5,?6,?7)", rusqlite::params![t.id, t.project_id, t.account_id, attempt, t.generation, revision, "a".repeat(40)]).unwrap();
    c().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
    let satisfied = || crate::optimization::completion::satisfied(&st.store, &st.store.thread(&t.id).unwrap()).unwrap();
    assert!(satisfied());

    let token = uuid::Uuid::new_v4().to_string();
    let again = || send_with(st.clone(), sink.clone(), &t.id, "Please add tests", "User", &[], None, Some(&token));
    again().await.unwrap();
    eventually("the answer", || st.store.items(&t.id, None).unwrap().iter().any(|i| i.text == "Cloud says: Please add tests")).await;
    eventually("the end of the turn", || status(&st, &t) == "idle").await;
    let phase: String = c().query_row("SELECT phase FROM optimization_work_queue WHERE id=?1", [&t.id], |r| r.get(0)).unwrap();
    assert_eq!(phase, "running");
    // Done again, but without a verified result nothing may start on it.
    stop_and_wait(&st, &t.id).await;
    st.store.mark_worker_done(&t.id, st.store.thread(&t.id).unwrap().generation).unwrap();
    assert!(!satisfied());
    // A repeated request for the same message opens nothing.
    assert!(again().await.is_err());
    assert_eq!(status(&st, &t), "done");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cloud_worker_can_start_from_another_branch() {
    let (d, st, _sink, p) = overflow_fixture();
    {
        let mut s = st.settings.write().unwrap();
        s.cloud_first = true;
        s.max_workers = 8;
    }
    let head = "b".repeat(40);
    let branches = d.path().join("branches");
    fs::create_dir(&branches).unwrap();
    fs::write(branches.join("claude+old-work"), &head).unwrap();
    let args = |extra: serde_json::Value| {
        let mut a = json!({"title": "Correct it", "task": "Do the thing: fix the save.", "start_from_branch": "claude/old-work"});
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        a
    };
    for (extra, backend, merge) in [
        (json!({}), "codex", format!("git merge --squash {head}` and commit")),
        (json!({"backend": "claude", "cloud": true}), "claude", format!("git merge --no-edit {head}`")),
    ] {
        let row = tool(&st, &p.id, "spawn_worker", args(extra)).await.unwrap();
        let row: serde_json::Value = serde_json::from_str(&row).unwrap();
        assert_eq!((&row["cloud"], &row["provider"]), (&json!(true), &json!(backend)), "{row}");
        let t = st.store.thread(row["id"].as_str().unwrap()).unwrap();
        assert!(t.task.contains(&merge) && t.task.contains("Never push to `claude/old-work`") && t.task.ends_with("fix the save."), "{}", t.task);
        assert!(t.branch.as_deref().is_some_and(|b| b != "claude/old-work"), "a branch of its own");
        wait_status(&st, &t.id, &["idle", "cloud_pending", "failed"]).await;
        assert_ne!(status(&st, &t), "failed", "{:?}", st.store.thread(&t.id).unwrap().error);
        if backend == "claude" {
            assert!(fs::read_to_string(d.path().join("briefs")).unwrap().contains(&merge));
        } else {
            stop_and_wait(&st, &t.id).await;
        }
    }
    let count = st.store.threads(Some(&p.id)).unwrap().len();
    for (extra, why) in [
        (json!({"start_from_branch": "claude/gone"}), "isn't on GitHub"),
        (json!({"start_from_branch": "main"}), "Leave out start_from_branch"),
        (json!({"start_from_branch": "a b"}), "invalid branch name"),
        (json!({"permission_profile": "read_only", "cloud": true, "backend": "codex"}), "Read-only cloud work"),
    ] {
        let e = tool(&st, &p.id, "spawn_worker", args(extra)).await.unwrap_err();
        assert!(format!("{e:#}").contains(why), "{e:#}");
    }
    assert_eq!(st.store.threads(Some(&p.id)).unwrap().len(), count, "a refused start leaves nothing behind");
}
