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
    let id = request_final(st, t, sha);
    assert!(st
        .store
        .resolve_signoff(&id, "Approve", Some(sha))
        .unwrap()
        .1
        .is_some());
}

fn request_final(st: &AppState, t: &Thread, sha: &str) -> String {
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
    d.id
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

fn scratch_fixture() -> (
    tempfile::TempDir,
    Arc<AppState>,
    Sink,
    Thread,
    crate::mcp::Grant,
) {
    let (root, st, sink, _, p) = setup(false);
    st.settings.write().unwrap().notifications = false;
    let t = st
        .store
        .create_thread(
            &p.id,
            "Art",
            "-",
            "claude",
            "a",
            None,
            "edit_in_worktree",
            "user",
        )
        .unwrap();
    let dir = scratch_dir(&st, &p.id, &t.id);
    fs::create_dir_all(&dir).unwrap();
    st.store
        .set_thread_worktree(&t.id, dir.to_str().unwrap(), None, None)
        .unwrap();
    st.store.set_thread_visual(&t.id, true).unwrap();
    st.store.set_thread_status(&t.id, "working", None).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    for kind in ["concept", "progress", "final"] {
        st.store
            .add_visual(crate::store::NewVisual {
                id: kind,
                project_id: &p.id,
                thread_id: Some(&t.id),
                kind,
                caption: kind,
                file: kind,
                mime: "image/png",
                by_label: "Worker",
                by_backend: "claude",
            })
            .unwrap();
    }
    let g = crate::mcp::Grant {
        owner: crate::mcp::Owner::Worker,
        thread_id: t.id.clone(),
        project_id: p.id,
    };
    (root, st, sink, t, g)
}

#[tokio::test]
async fn local_scratch_worker_can_request_a_concept_without_a_commit() {
    let (_dir, st, sink, t, g) = scratch_fixture();
    let p = st.store.project(&t.project_id).unwrap();
    let instructions = brief(&p, &t, PermissionProfile::EditInWorktree, "");
    assert!(instructions.contains("only concept images") && !instructions.contains("open_pr"));
    for images in [json!(["progress"]), json!(["final"]), json!([1]), json!([])] {
        let args = json!({"question":"Approve?", "images":images});
        assert!(
            crate::mcp::tools::call(&st, &g, "request_visual_signoff", &args)
                .await
                .is_err()
        );
    }
    assert!(st.store.open_decisions().unwrap().is_empty());
    let args = json!({"question":"Approve this concept?"});
    let request = crate::mcp::tools::call(&st, &g, "request_visual_signoff", &args);
    let answer = async {
        let card = st.store.open_decisions().unwrap().pop().unwrap();
        assert!(card.concept_only && card.signoff_sha.is_none());
        assert_eq!(card.images, ["concept"]);
        coordinator::answer_decision(st.clone(), sink, &card.id, "Approve")
            .await
            .unwrap();
    };
    let (reply, _) = tokio::join!(biased; request, answer);
    assert_eq!(reply.unwrap(), "The user answered: Approve");
    assert_eq!(st.store.visual("concept").unwrap().status, "approved");
    assert_eq!(st.store.visual("final").unwrap().status, "new");
    assert!(review_gate(&st, &t).await.is_err());
}

#[tokio::test]
async fn scratch_approval_expires_if_git_is_initialized_before_answer() {
    let (_dir, st, sink, t, g) = scratch_fixture();
    let args = json!({"question":"Approve?", "images":["concept"]});
    let request = || crate::mcp::tools::call(&st, &g, "request_visual_signoff", &args);
    let answer = async {
        let card = st.store.open_decisions().unwrap().pop().unwrap();
        let dir = scratch_dir(&st, &t.project_id, &t.id);
        git::git(&dir, &["init", "-q", "-b", "main"]).unwrap();
        coordinator::answer_decision(st.clone(), sink, &card.id, "Approve")
            .await
            .unwrap();
    };
    let (reply, _) = tokio::join!(biased; request(), answer);
    assert!(reply.unwrap().contains("Expired visual request"));
    assert_eq!(st.store.visual("concept").unwrap().status, "new");
    assert!(request().await.is_err());
    assert!(st.store.open_decisions().unwrap().is_empty());
}

#[tokio::test]
async fn git_worker_with_unresolved_head_cannot_request_an_unpinned_concept() {
    let (root, st, sink, t, sha) = local_fixture();
    st.settings.write().unwrap().notifications = false;
    st.store
        .add_visual(crate::store::NewVisual {
            id: "idea",
            project_id: &t.project_id,
            thread_id: Some(&t.id),
            kind: "concept",
            caption: "Idea",
            file: "idea",
            mime: "image/png",
            by_label: "Worker",
            by_backend: "codex",
        })
        .unwrap();
    let g = crate::mcp::Grant {
        owner: crate::mcp::Owner::Worker,
        thread_id: t.id.clone(),
        project_id: t.project_id.clone(),
    };
    let args = json!({"question":"Approve?", "images":["idea"]});
    let request = || crate::mcp::tools::call(&st, &g, "request_visual_signoff", &args);
    let answer = async {
        let card = st.store.open_decisions().unwrap().pop().unwrap();
        assert!(!card.concept_only);
        assert_eq!(card.signoff_sha.as_ref(), Some(&sha));
        // Preserve the stored branch name but replace its checkout with an unborn HEAD.
        let wt = root.path().join("worker");
        fs::rename(&wt, root.path().join("saved")).unwrap();
        fs::create_dir(&wt).unwrap();
        git::git(&wt, &["init", "-q", "-b", t.branch.as_deref().unwrap()]).unwrap();
        coordinator::answer_decision(st.clone(), sink, &card.id, "Approve")
            .await
            .unwrap();
    };
    let (reply, _) = tokio::join!(biased; request(), answer);
    assert!(reply.unwrap().contains("Expired visual request"));
    assert_eq!(st.store.visual("idea").unwrap().status, "new");
    assert!(request()
        .await
        .unwrap_err()
        .to_string()
        .contains("known commit"));
    assert!(st.store.open_decisions().unwrap().is_empty());
}

#[tokio::test]
async fn nonvisual_worker_cannot_ignore_rejection_or_pending_signoff() {
    let (_d, st, sink, t, sha) = local_fixture();
    assert!(!t.visual);
    let prior = review_gate(&st, &t).await.unwrap();
    let id = request_final(&st, &t, &sha);
    assert!(review_gate(&st, &t).await.is_err());
    st.store
        .resolve_signoff(&id, "Change the lighting", Some(&sha))
        .unwrap();
    let error = review_gate(&st, &t).await.err().unwrap();
    assert!(error.to_string().contains("Change the lighting"));
    // A previously captured approval cannot bypass the new rejection either.
    let error = publish_reviewed(&st, &sink, &t, &prior, "", false, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("sign-off changed"), "{error}");
    verdict(&st, &t, &sha, true);
    assert!(review_gate(&st, &t).await.is_err());
    signoff(&st, &t, &sha);
    review_gate(&st, &t).await.unwrap();
    request_final(&st, &t, &sha);
    assert!(review_gate(&st, &t).await.is_err());
}

#[tokio::test]
async fn legacy_rejection_without_decision_still_blocks_publication() {
    let (_d, st, sink, t, _) = local_fixture();
    st.store
        .add_item(
            &t.id,
            "signoff",
            "You",
            "Revise the design",
            Some(&json!({"approved":false})),
            Some("changes"),
            None,
        )
        .unwrap();
    let error = open_pr(&st, &sink, &t.id, "", false).await.unwrap_err();
    assert!(error.to_string().contains("Revise the design"), "{error}");
}

#[tokio::test]
async fn transferred_draft_uses_the_canonical_head_filter_without_retrying_create() {
    let sha = "a".repeat(40);
    for mode in ["stable", "existing", "duplicate"] {
        let (d, st, _, _) = web_fixture();
        let root = d.path();
        fs::write(root.join("transfer"), "").unwrap();
        fs::write(root.join("race"), mode).unwrap();
        fs::write(root.join("head"), &sha).unwrap();
        if mode == "existing" {
            fs::write(root.join("created"), "codex/task").unwrap();
        }
        let result = crate::github::open_pr_for_pushed(
            &st, "Indenex/council", "codex/task", "main", "Work", "Body", "codex", &sha, || Ok(()),
        )
        .await;
        assert_eq!(
            fs::read_to_string(root.join("queried")).unwrap(),
            "head=Indenex-Studio:codex/task"
        );
        let creates = fs::read_to_string(root.join("creates")).unwrap_or_default();
        assert_eq!(creates, if mode == "existing" { "" } else { "Indenex/council\n" });
        if mode == "stable" {
            assert_eq!(result.unwrap(), "https://github.com/Indenex-Studio/council/pull/7");
        } else {
            assert!(result.is_err(), "accepted {mode} draft");
        }
    }
}

#[tokio::test]
async fn only_empty_creation_or_one_expected_draft_can_reach_git_push() {
    let draft = json!({"html_url":URL,"state":"open","draft":true,
        "head":{"repo":{"full_name":"org/demo"},"ref":"codex/task"},
        "base":{"repo":{"full_name":"org/demo"},"ref":"main"}});
    let mut ready = draft.clone();
    ready["draft"] = json!(false);
    let mut other = draft.clone();
    other["base"]["ref"] = json!("release");
    let mut fork = draft.clone();
    fork["head"]["repo"]["full_name"] = json!("fork/demo");
    let mut unexpected = draft.clone();
    unexpected["html_url"] = json!("https://github.com/org/demo/pull/8");
    for (update, response, reaches_push) in [
        (false, json!([ready]), false),
        (false, json!([draft]), false),
        (false, json!({"error":"unknown"}), false),
        (true, json!([]), false),
        (true, json!([ready]), false),
        (true, json!([draft, other]), false),
        (true, json!([other]), false),
        (true, json!([fork]), false),
        (true, json!([unexpected]), false),
        (false, json!([]), true),
        (true, json!([draft]), true),
    ] {
        let (d, st, sink, t, sha) = local_fixture();
        st.settings.write().unwrap().github_enabled = true;
        let t = if update { attach_pr(&st, &t) } else { t };
        let approved = review_gate(&st, &t).await.unwrap();
        fs::write(d.path().join("open-prs"), response.to_string()).unwrap();
        let err = publish_reviewed(&st, &sink, &t, &approved, "", false, t.pr_url.as_deref())
            .await
            .unwrap_err();
        assert_eq!(
            fs::read_to_string(d.path().join("queried")).unwrap_or_default(),
            "head=org:codex/task",
            "{err:#}"
        );
        assert!(!d.path().join("created").exists());
        let trace = st.paths.runtime.join("push.trace");
        assert_eq!(trace.exists(), reaches_push, "{response} {err:#}");
        if reaches_push {
            let log = fs::read_to_string(trace).unwrap();
            assert!(
                log.contains("push --no-follow-tags")
                    && log.contains(&format!("{sha}:refs/heads/codex/task")),
                "{log}"
            );
            assert!(err.to_string().contains("Git refused"), "{err:#}");
        }
    }
}

#[tokio::test]
async fn rejection_during_destination_lookup_stops_push() {
    let (d, st, sink, t, sha) = local_fixture();
    st.settings.write().unwrap().github_enabled = true;
    let approved = review_gate(&st, &t).await.unwrap();
    let root = d.path();
    fs::write(root.join("pause"), "api repos/org/demo/pulls").unwrap();
    let reject = async {
        tokio::time::timeout(Duration::from_secs(6), async {
            while !root.join("waiting").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let id = request_final(&st, &t, &sha);
        st.store
            .resolve_signoff(&id, "Change it", Some(&sha))
            .unwrap();
        fs::write(root.join("release"), "").unwrap();
    };
    let (result, _) = tokio::join!(
        publish_reviewed(&st, &sink, &t, &approved, "", false, None),
        reject
    );
    assert!(result.unwrap_err().to_string().contains("sign-off changed"));
    assert!(!st.paths.runtime.join("push.trace").exists());
}

#[tokio::test]
async fn draft_confirmation_refuses_conditions_and_replaced_question() {
    for replace in [false, true] {
        let (d, st, sink, t, sha) = local_fixture();
        {
            let mut settings = st.settings.write().unwrap();
            settings.github_enabled = true;
            settings.github_confirm_writes = true;
            settings.notifications = false;
        }
        let grant = crate::mcp::Grant {
            owner: crate::mcp::Owner::Worker,
            thread_id: t.id.clone(),
            project_id: t.project_id.clone(),
        };
        let args = json!({"title":"Proposed draft"});
        let request = crate::mcp::tools::call(&st, &grant, "open_pr", &args);
        let answer = async {
            let card = st.store.open_decisions().unwrap().pop().unwrap();
            for field in ["org/demo", "codex/task", "main", &sha, "Proposed draft"] {
                assert!(card.question.contains(field), "{}", card.question);
            }
            let response = if replace {
                st.store
                    .conn()
                    .execute(
                        "UPDATE decisions SET question='Another operation' WHERE id=?1",
                        [&card.id],
                    )
                    .unwrap();
                "Allow"
            } else {
                "Allow only after another review"
            };
            coordinator::answer_decision(st.clone(), sink, &card.id, response)
                .await
                .unwrap();
        };
        let (reply, _) = tokio::join!(biased; request,answer);
        assert!(reply.unwrap_err().to_string().contains("declined"));
        assert!(!d.path().join("queried").exists());
        assert!(!st.paths.runtime.join("push.trace").exists());
    }
}

#[tokio::test]
async fn verified_local_delivery_tracks_first_push_and_update_only_after_remote_check() {
    let (d, st, _, t, _) = local_fixture();
    let events: Events = Default::default();
    let copy = events.clone();
    let sink: Sink = Arc::new(move |name, payload| copy.lock().unwrap().push((name.into(), payload)));
    st.settings.write().unwrap().github_enabled = true;
    let wt = d.path().join("worker");
    let bare = st.paths.runtime.join("test-origin.git");
    let delivery = || {
        let state = git::delivery(&wt, "codex/task", "main").unwrap();
        (state.pushed, state.unpushed)
    };
    for phase in ["refused", "create", "update", "after-view"] {
        if phase == "create" {
            git::git(&wt, &["init", "--bare", bare.to_str().unwrap()]).unwrap();
        }
        let t = st.store.thread(&t.id).unwrap();
        git::git(&wt, &["commit", "--allow-empty", "-qm", phase]).unwrap();
        let sha = publication::local_head(&t).unwrap();
        verdict(&st, &t, &sha, true);
        fs::write(d.path().join("race"), phase).unwrap();
        fs::write(d.path().join("head"), &sha).unwrap();
        let before = delivery();
        assert!(before.1 > 0);
        let approved = review_gate(&st, &t).await.unwrap();
        events.lock().unwrap().clear();
        let result = publish_reviewed(
            &st,
            &sink,
            &t,
            &approved,
            "Work",
            false,
            t.pr_url.as_deref(),
        )
        .await;
        // PR updates refresh delivery without overwriting the current turn status.
        {
            let recorded = events.lock().unwrap();
            assert!(!recorded.iter().any(|(_, e)| e["kind"] == "status"));
            let prs: Vec<_> = recorded.iter().filter(|(_,e)| e["kind"] == "pr").collect();
            if matches!(phase, "create" | "update") {
                assert_eq!(prs.len(), 1);
                assert_eq!(prs[0].1, json!({"thread_id":t.id,"kind":"pr","url":URL}));
            } else {
                assert!(prs.is_empty());
            }
        }
        if phase == "refused" {
            assert!(result.unwrap_err().to_string().contains("Git refused"));
            assert_eq!(delivery(), (false, 1));
            continue;
        }
        assert_eq!(
            git::git(&bare, &["rev-parse", "refs/heads/codex/task"])
                .unwrap()
                .trim(),
            sha
        );
        if phase == "after-view" {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("Remote branch changed"));
            assert_eq!(delivery(), before);
        } else {
            assert_eq!(result.unwrap(), URL);
            assert_eq!(delivery(), (true, 0));
            assert!(delivery_of(&t).unwrap().summary().is_none());
            assert_eq!(
                git::git(&wt, &["rev-parse", "refs/remotes/origin/codex/task"])
                    .unwrap()
                    .trim(),
                sha
            );
        }
    }
}

#[tokio::test]
async fn concurrent_fetch_wins_over_publication_tracking() {
    let (d, st, sink, t, _) = local_fixture();
    st.settings.write().unwrap().github_enabled = true;
    let wt = d.path().join("worker");
    let bare = st.paths.runtime.join("test-origin.git");
    git::git(&wt, &["init", "--bare", bare.to_str().unwrap()]).unwrap();
    git::git(&wt, &["commit", "--allow-empty", "-qm", "reviewed"]).unwrap();
    let sha = publication::local_head(&t).unwrap();
    verdict(&st, &t, &sha, true);
    let root = d.path();
    fs::write(root.join("race"), "stable").unwrap();
    fs::write(root.join("head"), &sha).unwrap();
    fs::write(root.join("pause"), "pr view").unwrap();
    let approved = review_gate(&st, &t).await.unwrap();
    let tracking = "refs/remotes/origin/codex/task";
    let fetch = async {
        tokio::time::timeout(Duration::from_secs(6), async {
            while !root.join("waiting").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        git::git(&wt, &["update-ref", tracking, "main"]).unwrap();
        fs::write(root.join("release"), "").unwrap();
    };
    let (result, _) = tokio::join!(
        publish_reviewed(&st, &sink, &t, &approved, "Work", false, None),
        fetch
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("Tracking ref changed"));
    assert_eq!(
        git::git(&wt, &["rev-parse", tracking]).unwrap(),
        git::git(&wt, &["rev-parse", "main"]).unwrap()
    );
    assert_eq!(delivery_of(&t).unwrap().unpushed, 1);
}
