use super::*;
use std::fs;

const URL: &str = "https://github.com/org/demo/pull/7";

fn verdict(st: &AppState, t: &Thread, sha: &str, passed: bool) -> Item {
    st.store
        .add_item(
            &t.id,
            "review",
            "Reviewer",
            "checked",
            Some(&json!({"passed":passed, "branch":t.branch, "expected_sha":sha, "commit":sha})),
            Some(if passed { "passed" } else { "failed" }),
            None,
        )
        .unwrap()
}

fn signoff(st: &AppState, t: &Thread, sha: &str) {
    let image = uuid::Uuid::new_v4().to_string();
    st.store
        .add_visual(crate::store::NewVisual {
            id: &image,
            project_id: &t.project_id,
            thread_id: Some(&t.id),
            kind: "final",
            caption: "Preview",
            file: &image,
            mime: "image/png",
            by_label: "Worker",
            by_backend: "claude",
        })
        .unwrap();
    let d = st
        .store
        .request_signoff(
            &t.project_id,
            &t.id,
            "Worker",
            "Approve?",
            &[image],
            &t.id,
            sha,
        )
        .unwrap();
    assert!(st
        .store
        .resolve_signoff(&d.id, "Approve", Some(sha))
        .unwrap()
        .1
        .is_some());
}

#[tokio::test]
async fn visual_request_does_not_follow_head_while_waiting_for_owner() {
    let (d, st, sink, t, head) = local_fixture();
    st.settings.write().unwrap().notifications = false;
    st.store.set_thread_visual(&t.id, true).unwrap();
    st.store
        .add_visual(crate::store::NewVisual {
            id: "preview",
            project_id: &t.project_id,
            thread_id: Some(&t.id),
            kind: "final",
            caption: "Preview",
            file: "preview",
            mime: "image/png",
            by_label: "Worker",
            by_backend: "claude",
        })
        .unwrap();
    let g = crate::mcp::Grant {
        owner: crate::mcp::Owner::Worker,
        thread_id: t.id.clone(),
        project_id: t.project_id.clone(),
    };
    let args = json!({"question":"Approve?", "images":["preview"]});
    let request = crate::mcp::tools::call(&st, &g, "request_visual_signoff", &args);
    let answer = async {
        let card = st.store.open_decisions().unwrap().pop().unwrap();
        assert_eq!(card.signoff_sha.as_ref(), Some(&head));
        git::git(
            &d.path().join("worker"),
            &["commit", "--allow-empty", "-qm", "moved"],
        )
        .unwrap();
        coordinator::answer_decision(st.clone(), sink, &card.id, "Approve")
            .await
            .unwrap();
    };
    let (reply, _) = tokio::join!(biased; request,answer);
    assert!(reply.unwrap().contains("Expired visual request"));
    assert_eq!(st.store.visual("preview").unwrap().status, "new");
    assert!(!st
        .store
        .items(&t.id, None)
        .unwrap()
        .iter()
        .any(|i| i.kind == "signoff"));
}

fn attach_pr(st: &AppState, t: &Thread) -> Thread {
    st.store
        .conn()
        .execute("UPDATE threads SET pr_url=?1 WHERE id=?2", [URL, &t.id])
        .unwrap();
    st.store.thread(&t.id).unwrap()
}

fn local_fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Thread, String) {
    let (d, st, sink, project) = web_fixture();
    // Even on a regression the test cannot dispatch a push.
    st.settings.write().unwrap().github_enabled = false;
    let repo = d.path().join("repo");
    let wt = d.path().join("worker");
    let branch = "codex/task";
    git::git(
        &repo,
        &["remote", "add", "origin", "https://github.com/org/demo.git"],
    )
    .unwrap();
    git::add_worktree(&repo, &wt, branch, "main").unwrap();
    let t = st
        .store
        .create_thread(
            &project.id,
            "Work",
            "task",
            "codex",
            "a",
            None,
            "edit_in_worktree",
            "user",
        )
        .unwrap();
    st.store
        .reserve_branch(&t.id, &project, branch, "main")
        .unwrap();
    st.store
        .set_thread_worktree(&t.id, wt.to_str().unwrap(), Some(branch), Some("main"))
        .unwrap();
    let t = st.store.thread(&t.id).unwrap();
    let sha = publication::local_head(&t).unwrap();
    verdict(&st, &t, &sha, true);
    (d, st, sink, t, sha)
}

#[tokio::test]
async fn local_creation_and_update_refuse_retarget_even_with_matching_new_origin() {
    for update in [false, true] {
        let (d, st, sink, t, sha) = local_fixture();
        let t = if update { attach_pr(&st, &t) } else { t };
        let approved = review_gate(&st, &t).await.unwrap();
        let mut input = project_input(&st.store.project(&t.project_id).unwrap());
        input.github_repo = Some("org/other".into());
        st.store.update_project(&t.project_id, &input).unwrap();
        let err = publish_reviewed(&st, &sink, &t, &approved, "", false, t.pr_url.as_deref())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("reservation"), "{err}");
        verdict(&st, &t, &sha, true);
        // Replacing origin as well must not manufacture a valid reservation.
        git::git(
            &d.path().join("worker"),
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/org/other.git",
            ],
        )
        .unwrap();
        let err = open_pr(&st, &sink, &t.id, "", false).await.unwrap_err();
        assert!(err.to_string().contains("reservation"), "{err}");
        assert_eq!(st.store.thread(&t.id).unwrap().pr_url, t.pr_url);
    }
}

#[tokio::test]
async fn local_push_plan_is_pinned_to_one_destination_and_reviewed_commit() {
    let (d, st, _, t, sha) = local_fixture();
    let wt = d.path().join("worker");
    let plan = crate::github::publication::prepare("org/demo", "codex/task", &sha, |args| {
        git::git(&wt, args)
    })
    .unwrap();
    assert_eq!(plan.refspec, format!("{sha}:refs/heads/codex/task"));
    assert_eq!(plan.url, "https://github.com/org/demo.git");
    git::git(
        &wt,
        &[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            "https://github.com/org/demo.git",
        ],
    )
    .unwrap();
    git::git(
        &wt,
        &[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            "https://github.com/org/other.git",
        ],
    )
    .unwrap();
    assert!(review_gate(&st, &t).await.is_err());
    git::git(&wt, &["config", "--unset-all", "remote.origin.pushurl"]).unwrap();
    review_gate(&st, &t).await.unwrap();
    git::git(&wt, &["checkout", "-qb", "different"]).unwrap();
    assert!(review_gate(&st, &t).await.is_err());
}

#[tokio::test]
async fn same_sha_replacement_during_confirmation_requires_a_new_confirmation() {
    for visual in [false, true] {
        let (_d, st, sink, t, sha) = local_fixture();
        st.store.set_thread_visual(&t.id, true).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        signoff(&st, &t, &sha);
        let approved = review_gate(&st, &t).await.unwrap();
        if visual {
            signoff(&st, &t, &sha);
        } else {
            verdict(&st, &t, &sha, true);
        }
        let err = publish_reviewed(&st, &sink, &t, &approved, "", false, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("sign-off changed"), "{err}");
        if visual {
            assert!(review_gate(&st, &t).await.is_err());
            verdict(&st, &t, &sha, true);
        }
        review_gate(&st, &t).await.unwrap();
    }
}

#[tokio::test]
async fn same_sha_supersession_before_create_after_create_and_during_update() {
    for (backend, phase, update, visual) in [
        (BackendKind::Claude, "label list", false, false),
        (BackendKind::Codex, "pr view", false, false),
        (BackendKind::Claude, "pr view", true, false),
        (BackendKind::Codex, "pr view", true, true),
    ] {
        let (d, st, _, t) = delivered_cloud_fixture(backend).await;
        let root = d.path();
        let sha = "a".repeat(40);
        fs::write(root.join("head"), &sha).unwrap();
        fs::write(root.join("comparison"), "ahead").unwrap();
        fs::write(root.join("race"), "stable").unwrap();
        fs::write(root.join("pause"), phase).unwrap();
        if visual {
            st.store.set_thread_visual(&t.id, true).unwrap();
            signoff(&st, &t, &sha);
        }
        let t = if update {
            fs::write(root.join("created"), t.branch.as_ref().unwrap()).unwrap();
            attach_pr(&st, &t)
        } else {
            t
        };
        let original = verdict(&st, &t, &sha, true);
        let approved = review_gate(&st, &t).await.unwrap();
        let events: Events = Default::default();
        let seen = events.clone();
        let sink: Sink = Arc::new(move |name, data| seen.lock().unwrap().push((name.into(), data)));
        let mutate = async {
            tokio::time::timeout(Duration::from_secs(6), async {
                while !root.join("waiting").exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("fake GitHub never reached barrier");
            if visual {
                signoff(&st, &t, &sha);
            } else {
                verdict(&st, &t, &sha, false);
            }
            fs::write(root.join("release"), "").unwrap();
        };
        let (result, _) = tokio::join!(
            publish_reviewed(&st, &sink, &t, &approved, "", false, t.pr_url.as_deref()),
            mutate
        );
        assert!(result.unwrap_err().to_string().contains("sign-off changed"));
        assert_eq!(root.join("created").exists(), phase != "label list");
        assert_eq!(st.store.thread(&t.id).unwrap().pr_url, t.pr_url);
        assert!(!st
            .store
            .items(&t.id, None)
            .unwrap()
            .iter()
            .any(|it| it.text.starts_with("Verified draft")));
        assert_eq!(
            st.store.item(&original.id).unwrap().status.as_deref(),
            Some("stale")
        );
        assert!(events
            .lock()
            .unwrap()
            .iter()
            .any(|(name, e)| name == "thread-event"
                && e["thread_id"] == t.id
                && e["kind"] == "item_updated"
                && e["item"]["id"] == original.id
                && e["item"]["status"] == "stale"
                && e["item"]["data"]["invalidated"] == true));
        if !visual {
            let latest = st
                .store
                .items(&t.id, None)
                .unwrap()
                .into_iter()
                .rev()
                .find(|it| it.kind == "review")
                .unwrap();
            assert_eq!(latest.status.as_deref(), Some("failed"));
        }
    }
}

#[tokio::test]
async fn stale_before_first_write_updates_only_the_captured_verdict() {
    let (d, st, _, t, _) = local_fixture();
    let original = st.store.items(&t.id, None).unwrap().pop().unwrap();
    let approved = review_gate(&st, &t).await.unwrap();
    git::git(
        &d.path().join("worker"),
        &["commit", "--allow-empty", "-qm", "new head"],
    )
    .unwrap();
    let newer = verdict(&st, &t, &publication::local_head(&t).unwrap(), true);
    let (tx, rx) = std::sync::mpsc::channel();
    let sink: Sink = Arc::new(move |_, e| {
        if e["kind"] == "item_updated" {
            tx.send(e).unwrap()
        }
    });
    assert!(publish_reviewed(&st, &sink, &t, &approved, "", false, None)
        .await
        .is_err());
    let events: Vec<_> = rx.try_iter().collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["item"]["id"], original.id);
    assert_eq!(events[0]["item"]["status"], "stale");
    assert_eq!(
        st.store.item(&newer.id).unwrap().status.as_deref(),
        Some("passed")
    );
}
