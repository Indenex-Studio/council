use super::*;
use crate::github::publication::Destination;
use std::fs;

const URL: &str = "https://github.com/org/demo/pull/7";
const MOVED_URL: &str = "https://github.com/new-org/demo/pull/7";

/// Most tests here use a repository that never moves. Resolve it the way the entry points
/// do, then publish. Tests with GitHub off fail on local state before its identity matters.
async fn publish_reviewed(
    st: &AppState,
    sink: &Sink,
    t: &Thread,
    approved: &publication::Approval,
    title: &str,
    closes: bool,
    existing: Option<&str>,
) -> Result<String> {
    let enabled = st.settings().github_enabled;
    st.settings.write().unwrap().github_enabled = true;
    let destination = Destination::resolve(st, &approved.repo).await;
    st.settings.write().unwrap().github_enabled = enabled;
    Ok(super::publish_reviewed(st, sink, t, approved, &destination?, title, closes, existing).await?.url)
}

async fn next_card(st: &AppState) -> crate::store::Decision {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if let Some(card) = st.store.open_decisions().unwrap().pop() {
                return card;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("no confirmation was requested")
}

/// A reviewed local worker whose repository moved from org/demo to new-org/demo.
fn moved_fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Thread, String, crate::mcp::Grant) {
    let (d, st, sink, t, sha) = local_fixture();
    {
        let mut settings = st.settings.write().unwrap();
        settings.github_enabled = true;
        settings.notifications = false;
    }
    fs::write(d.path().join("transfer"), "org/demo new-org/demo").unwrap();
    fs::write(d.path().join("race"), "stable").unwrap();
    fs::write(d.path().join("head"), &sha).unwrap();
    let grant = crate::mcp::Grant {
        owner: crate::mcp::Owner::Worker,
        thread_id: t.id.clone(),
        project_id: t.project_id.clone(),
    };
    (d, st, sink, t, sha, grant)
}

/// No push, label, issue or draft write reached GitHub.
fn assert_nothing_written(st: &AppState, root: &Path) {
    assert!(!st.paths.runtime.join("push.trace").exists());
    for file in ["writes", "creates", "created"] {
        assert!(!root.join(file).exists(), "wrote {file}");
    }
}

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

pub(super) fn local_fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Thread, String) {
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
    let plan = crate::github::publication::prepare("org/demo", None, "codex/task", &sha, |args| {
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

/// A GitHub outage while a pull request is being opened used to throw the passed review away, and
/// the work then waited for a new one.
#[tokio::test]
async fn a_review_survives_a_github_that_is_away() {
    use std::os::unix::fs::PermissionsExt;
    for (says, kept) in [("HTTP 503: Service Unavailable", true), ("HTTP 404: Not Found", false)] {
        let (d, st, sink, t, _) = local_fixture();
        let review = st.store.items(&t.id, None).unwrap().pop().unwrap();
        st.settings.write().unwrap().github_enabled = true;
        let approved = review_gate(&st, &t).await.unwrap();
        let destination = Destination::for_worker(&st, &t, &approved.repo).await.unwrap();
        let away = d.path().join("away");
        fs::write(&away, format!("#!/bin/sh\necho '{says}' >&2\nexit 1\n")).unwrap();
        fs::set_permissions(&away, fs::Permissions::from_mode(0o700)).unwrap();
        st.settings.write().unwrap().gh_path = away.display().to_string();
        let err = super::super::publish_reviewed(&st, &sink, &t, &approved, &destination, "", false, None).await.unwrap_err();
        let status = st.store.item(&review.id).unwrap().status;
        assert_eq!(status.as_deref() == Some("passed"), kept, "{says}: {err:#}");
    }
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
    for mode in ["stable", "existing", "duplicate", "lost"] {
        let (d, st, _, _) = web_fixture();
        let root = d.path();
        fs::write(root.join("transfer"), "Indenex/council Indenex-Studio/council").unwrap();
        fs::write(root.join("race"), mode).unwrap();
        fs::write(root.join("head"), &sha).unwrap();
        fs::write(root.join("no-labels"), "").unwrap();
        if mode == "existing" {
            fs::write(root.join("created"), "codex/task").unwrap();
        }
        if mode == "lost" {
            fs::write(root.join("lose-create"), "").unwrap();
        }
        let destination = Destination::resolve(&st, "Indenex/council").await.unwrap();
        let result = crate::github::open_pr_for_pushed(
            &st, &destination, "codex/task", "main", "Work", "Body", "codex", &sha, || Ok(()),
        )
        .await;
        // The missing label is created under the new name too.
        let writes = fs::read_to_string(root.join("writes")).unwrap_or_default();
        assert_eq!(writes, if mode == "existing" { "" } else { "label create Indenex-Studio/council\n" });
        assert_eq!(
            fs::read_to_string(root.join("queried")).unwrap(),
            "head=Indenex-Studio:codex/task"
        );
        let creates = fs::read_to_string(root.join("creates")).unwrap_or_default();
        assert_eq!(creates, if mode == "existing" { "" } else { "Indenex-Studio/council\n" });
        if mode == "stable" {
            assert_eq!(result.unwrap(), "https://github.com/Indenex-Studio/council/pull/7");
        } else {
            assert!(result.is_err(), "accepted {mode} draft");
        }
    }
}

#[tokio::test]
async fn name_reassigned_after_preflight_stops_label_and_draft_creation() {
    let sha = "a".repeat(40);
    for missing_label in [false, true] {
        let (d, st, _, _) = web_fixture();
        let root = d.path();
        fs::write(root.join("transfer"), "org/demo new-org/demo").unwrap();
        fs::write(root.join("race"), "stable").unwrap();
        fs::write(root.join("head"), &sha).unwrap();
        fs::write(root.join("reassign-at-labels"), "").unwrap();
        if missing_label {
            fs::write(root.join("no-labels"), "").unwrap();
        }
        let destination = Destination::resolve(&st, "org/demo").await.unwrap();
        let err = crate::github::open_pr_for_pushed(
            &st, &destination, "codex/task", "main", "Work", "Body", "codex", &sha, || Ok(()),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("changed after approval"), "{err:#}");
        assert_nothing_written(&st, root);
    }
}

#[tokio::test]
async fn identity_or_name_drift_during_confirmation_stops_every_write() {
    // Another repository takes the name, or the repository moves while the question is open.
    for (file, content) in [("reassigned", ""), ("transfer", "org/demo new-org/demo")] {
        for update in [false, true] {
            let (d, st, sink, t, sha, grant) = moved_fixture();
            let root = d.path();
            fs::remove_file(root.join("transfer")).unwrap();
            st.settings.write().unwrap().github_confirm_writes = true;
            let t = if update { attach_pr(&st, &t) } else { t };
            let args = json!({"title":"Proposed draft"});
            let request = crate::mcp::tools::call(&st, &grant, "open_pr", &args);
            let answer = async {
                let card = next_card(&st).await;
                for field in ["org/demo", "repository ID 123", &sha] {
                    assert!(card.question.contains(field), "{}", card.question);
                }
                fs::write(root.join(file), content).unwrap();
                coordinator::answer_decision(st.clone(), sink, &card.id, "Allow").await.unwrap();
            };
            if update {
                // The fake needs an existing draft to describe. Remove it before checking writes.
                fs::write(root.join("created"), "codex/task").unwrap();
            }
            let (reply, _) = tokio::join!(biased; request, answer);
            let err = reply.unwrap_err();
            assert!(err.to_string().contains("changed after approval"), "{file}: {err:#}");
            if update {
                fs::remove_file(root.join("created")).unwrap();
            }
            assert_nothing_written(&st, root);
            assert_eq!(st.store.thread(&t.id).unwrap().pr_url, t.pr_url);
        }
    }
}

#[tokio::test]
async fn reused_name_and_unverified_transfer_are_refused_before_asking() {
    for (file, saved, expected) in [
        // The draft lives in the moved repository. The configured name is someone else's now.
        ("reassigned", Some(MOVED_URL), "does not belong"),
        ("mismatch", None, "Could not verify"),
        ("mismatch", Some(MOVED_URL), "Could not verify"),
    ] {
        let (d, st, _, t, _, grant) = moved_fixture();
        fs::write(d.path().join(file), "").unwrap();
        st.store
            .conn()
            .execute("UPDATE threads SET pr_url=?1 WHERE id=?2", rusqlite::params![saved, t.id])
            .unwrap();
        let err = crate::mcp::tools::call(&st, &grant, "open_pr", &json!({})).await.unwrap_err();
        assert!(err.to_string().contains(expected), "{err:#}");
        assert!(st.store.open_decisions().unwrap().is_empty());
        assert_nothing_written(&st, d.path());
        assert_eq!(st.store.thread(&t.id).unwrap().pr_url.as_deref(), saved);
    }
}

#[tokio::test]
async fn moved_repository_needs_an_answer_even_when_confirmations_are_off() {
    let (d, st, sink, t, _, grant) = moved_fixture();
    st.settings.write().unwrap().github_confirm_writes = false;
    // The desktop button shows no destination, so it can't approve a new one.
    let err = open_pr(&st, &sink, &t.id, "", false).await.unwrap_err();
    assert!(err.to_string().contains("redirects org/demo to new-org/demo"), "{err:#}");
    let args = json!({});
    let request = crate::mcp::tools::call(&st, &grant, "open_pr", &args);
    let answer = async {
        let card = next_card(&st).await;
        assert!(card.question.contains("new-org/demo (GitHub repository ID 123"), "{}", card.question);
        coordinator::answer_decision(st.clone(), sink.clone(), &card.id, "Deny").await.unwrap();
    };
    let (reply, _) = tokio::join!(biased; request, answer);
    assert!(reply.unwrap_err().to_string().contains("declined"));
    assert_nothing_written(&st, d.path());
}

#[tokio::test]
async fn moved_repository_draft_is_created_saved_and_updated_under_its_new_name() {
    let (d, st, sink, t, first, grant) = moved_fixture();
    st.settings.write().unwrap().github_confirm_writes = true;
    let root = d.path();
    let wt = root.join("worker");
    let bare = st.paths.runtime.join("test-origin.git");
    git::git(&wt, &["init", "--bare", bare.to_str().unwrap()]).unwrap();
    for phase in ["create", "update", "old spelling"] {
        let sha = if phase == "create" {
            first.clone()
        } else {
            git::git(&wt, &["commit", "--allow-empty", "-qm", phase]).unwrap();
            let sha = publication::local_head(&t).unwrap();
            verdict(&st, &t, &sha, true);
            fs::write(root.join("head"), &sha).unwrap();
            sha
        };
        if phase == "old spelling" {
            // A draft saved before the move gets its new name when it is next verified.
            attach_pr(&st, &t);
        }
        let args = json!({"title":"Work"});
        let request = crate::mcp::tools::call(&st, &grant, "open_pr", &args);
        let answer = async {
            let card = next_card(&st).await;
            assert!(card.question.contains("new-org/demo (GitHub repository ID 123"), "{}", card.question);
            assert!(card.question.contains(&sha), "{}", card.question);
            assert_eq!(card.question.contains(MOVED_URL), phase != "create", "{}", card.question);
            coordinator::answer_decision(st.clone(), sink.clone(), &card.id, "Allow").await.unwrap();
        };
        let (reply, _) = tokio::join!(biased; request, answer);
        assert!(reply.unwrap().contains(MOVED_URL));
        assert_eq!(st.store.thread(&t.id).unwrap().pr_url.as_deref(), Some(MOVED_URL));
        assert_eq!(git::git(&bare, &["rev-parse", "refs/heads/codex/task"]).unwrap().trim(), sha);
        assert_eq!(fs::read_to_string(root.join("creates")).unwrap(), "new-org/demo\n");
    }
}

fn retarget(st: &AppState, t: &Thread, repo: &str) {
    let mut input = project_input(&st.store.project(&t.project_id).unwrap());
    input.github_repo = Some(repo.into());
    st.store.update_project(&t.project_id, &input).unwrap();
}

/// Like `moved_fixture`, but the project already uses new-org/demo. The worker still has
/// its org/demo reservation and checkout, so it needs a verified transfer. Confirmations
/// are off to prove that a transfer asks anyway.
fn transferred_fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Thread, String, crate::mcp::Grant) {
    let (d, st, sink, t, sha, grant) = moved_fixture();
    st.settings.write().unwrap().github_confirm_writes = false;
    st.store
        .conn()
        .execute("UPDATE threads SET session_id='saved' WHERE id=?1", [&t.id])
        .unwrap();
    retarget(&st, &t, "new-org/demo");
    let t = st.store.thread(&t.id).unwrap();
    (d, st, sink, t, sha, grant)
}

async fn record_review(st: &Arc<AppState>, t: &Thread, sha: &str) -> Result<String> {
    let backend = if t.backend == "claude" { "codex" } else { "claude" };
    let account = st.store.accounts()?.into_iter().find(|a| a.kind.as_str() == backend).unwrap();
    let reviewer = st.store.create_thread(
        &t.project_id, "Review", "Inspect", backend, &account.id, None, "read_only", "user",
    )?;
    let grant = crate::mcp::Grant {
        owner: crate::mcp::Owner::Worker,
        thread_id: reviewer.id,
        project_id: t.project_id.clone(),
    };
    let args = json!({"id":t.id, "passed":true, "summary":"Checked", "expected_sha":sha});
    crate::mcp::tools::call(st, &grant, "record_review", &args).await
}

fn reviews(st: &AppState, t: &Thread) -> usize {
    st.store.items(&t.id, None).unwrap().iter().filter(|i| i.kind == "review").count()
}

#[tokio::test]
async fn verified_transfer_is_reviewed_confirmed_and_published_under_the_new_name() {
    let (d, st, sink, t, first, grant) = transferred_fixture();
    let root = d.path();
    let wt = root.join("worker");
    // The desktop button asks nothing, so a transfer can't be published from there.
    let err = open_pr(&st, &sink, &t.id, "", false).await.unwrap_err();
    assert!(err.to_string().contains("redirects org/demo to new-org/demo"), "{err:#}");
    assert_nothing_written(&st, root);
    let bare = st.paths.runtime.join("test-origin.git");
    git::git(&wt, &["init", "--bare", bare.to_str().unwrap()]).unwrap();
    for (phase, origin) in [("create", "org/demo"), ("old link", "org/demo"), ("new origin", "new-org/demo")] {
        git::git(&wt, &["remote", "set-url", "origin", &format!("https://github.com/{origin}.git")]).unwrap();
        let sha = if phase == "create" {
            first.clone()
        } else {
            git::git(&wt, &["commit", "--allow-empty", "-qm", phase]).unwrap();
            publication::local_head(&t).unwrap()
        };
        fs::write(root.join("head"), &sha).unwrap();
        record_review(&st, &t, &sha).await.unwrap();
        if phase == "old link" {
            attach_pr(&st, &t);
        }
        let args = json!({"title":"Work"});
        let request = crate::mcp::tools::call(&st, &grant, "open_pr", &args);
        let answer = async {
            let card = next_card(&st).await;
            for field in ["new-org/demo (GitHub repository ID 123", "; org/demo now redirects", &sha] {
                assert!(card.question.contains(field), "{phase}: {}", card.question);
            }
            coordinator::answer_decision(st.clone(), sink.clone(), &card.id, "Allow").await.unwrap();
        };
        let (reply, _) = tokio::join!(biased; request, answer);
        assert!(reply.unwrap().contains(MOVED_URL), "{phase}");
        assert_eq!(git::git(&bare, &["rev-parse", "refs/heads/codex/task"]).unwrap().trim(), sha);
        assert_eq!(fs::read_to_string(root.join("creates")).unwrap(), "new-org/demo\n");
        // The proof is never saved and the reservation keeps its original name.
        let saved = st.store.thread(&t.id).unwrap();
        assert!(saved.owner_rename.is_none());
        assert_eq!(saved.pr_url.as_deref(), Some(MOVED_URL));
        assert_eq!(
            st.store.worker_owner_change(&saved).unwrap(),
            Some(("org/demo".into(), "new-org/demo".into()))
        );
    }
}

#[tokio::test]
async fn transferred_cloud_workers_can_be_reviewed_signed_off_and_published() {
    for kind in [BackendKind::Claude, BackendKind::Codex] {
        let (d, st, sink, t) = delivered_cloud_fixture(kind).await;
        let root = d.path();
        let sha = "a".repeat(40);
        {
            let mut settings = st.settings.write().unwrap();
            settings.notifications = false;
            settings.github_confirm_writes = false;
        }
        for (file, content) in [
            ("transfer", "org/demo new-org/demo"), ("race", "stable"), ("head", &sha), ("comparison", "ahead"),
        ] {
            fs::write(root.join(file), content).unwrap();
        }
        retarget(&st, &t, "new-org/demo");
        // Without the proof the saved reservation still refuses the new name.
        assert!(current_head(&st, &t).await.is_err());
        record_review(&st, &t, &sha).await.unwrap();
        let image = "final-image";
        st.store
            .add_visual(crate::store::NewVisual {
                id: image, project_id: &t.project_id, thread_id: Some(&t.id), kind: "final",
                caption: "Final", file: image, mime: "image/png", by_label: "Worker", by_backend: "claude",
            })
            .unwrap();
        let grant = crate::mcp::Grant {
            owner: crate::mcp::Owner::Worker,
            thread_id: t.id.clone(),
            project_id: t.project_id.clone(),
        };
        for (tool, args, choice) in [
            ("request_visual_signoff", json!({"question":"Approve?", "images":[image]}), "Approve"),
            ("open_pr", json!({"title":"Work"}), "Allow"),
        ] {
            let request = crate::mcp::tools::call(&st, &grant, tool, &args);
            let answer = async {
                let card = next_card(&st).await;
                coordinator::answer_decision(st.clone(), sink.clone(), &card.id, choice).await.unwrap();
            };
            let (reply, _) = tokio::join!(biased; request, answer);
            let reply = reply.unwrap();
            assert!(reply.contains(if tool == "open_pr" { MOVED_URL } else { "Approve" }), "{reply}");
        }
        assert_eq!(st.store.visual(image).unwrap().status, "approved");
        assert_eq!(st.store.thread(&t.id).unwrap().pr_url.as_deref(), Some(MOVED_URL));
    }
}

#[tokio::test]
async fn unproven_transfer_is_refused_before_asking() {
    for (file, expected) in [
        // Someone else now owns the old name, so the reservation's identity is unknown.
        ("reassigned", "Cannot verify"),
        ("mismatch", "Cannot verify"),
        // The transfer proof and the publication lookup disagree on the repository ID.
        ("rest-mismatch", "does not lead to"),
    ] {
        let (d, st, _, t, sha, grant) = transferred_fixture();
        fs::write(d.path().join(file), "").unwrap();
        let before = reviews(&st, &t);
        if expected == "Cannot verify" {
            assert!(record_review(&st, &t, &sha).await.is_err());
            assert_eq!(reviews(&st, &t), before);
        }
        let err = crate::mcp::tools::call(&st, &grant, "open_pr", &json!({})).await.unwrap_err();
        assert!(err.to_string().contains(expected), "{file}: {err:#}");
        assert!(st.store.open_decisions().unwrap().is_empty());
        assert_nothing_written(&st, d.path());
    }
    // A proof accepts the old origin, not any origin.
    let (d, st, _, _, _, grant) = transferred_fixture();
    git::git(&d.path().join("worker"), &["remote", "set-url", "origin", "https://github.com/org/other.git"]).unwrap();
    let err = crate::mcp::tools::call(&st, &grant, "open_pr", &json!({})).await.unwrap_err();
    assert!(err.to_string().contains("origin or push destination differs"), "{err:#}");
    assert_nothing_written(&st, d.path());
}

#[tokio::test]
async fn publication_needs_a_destination_that_carries_the_worker_proof() {
    let (d, st, sink, t, _, _) = transferred_fixture();
    let err = review_gate(&st, &t).await.err().unwrap();
    assert!(err.to_string().contains("differs"), "{err:#}");
    let mut proven = t.clone();
    crate::github::reservation::verify(&st, &mut proven).await.unwrap();
    let approved = review_gate(&st, &proven).await.unwrap();
    // This destination never showed the old name, so no answer can cover the transfer.
    let err = publish_reviewed(&st, &sink, &proven, &approved, "", false, None).await.unwrap_err();
    assert!(err.to_string().contains("does not lead to"), "{err:#}");
    assert_nothing_written(&st, d.path());
}

#[tokio::test]
async fn another_claim_under_either_name_blocks_a_transferred_publication() {
    for name in ["org/demo", "new-org/demo"] {
        for during in [false, true] {
            let (d, st, sink, t, _, grant) = transferred_fixture();
            let claim = || {
                let other = st
                    .store
                    .create_thread(&t.project_id, "Other", "task", "codex", "b", None, "edit_in_worktree", "user")
                    .unwrap();
                st.store
                    .conn()
                    .execute(
                        "UPDATE threads SET branch=?1, reserved_repo=?2 WHERE id=?3",
                        rusqlite::params![t.branch, name, other.id],
                    )
                    .unwrap();
            };
            let args = json!({});
            let request = crate::mcp::tools::call(&st, &grant, "open_pr", &args);
            let err = if during {
                let answer = async {
                    let card = next_card(&st).await;
                    claim();
                    coordinator::answer_decision(st.clone(), sink, &card.id, "Allow").await.unwrap();
                };
                tokio::join!(biased; request, answer).0.unwrap_err()
            } else {
                claim();
                let err = request.await.unwrap_err();
                assert!(st.store.open_decisions().unwrap().is_empty());
                err
            };
            assert!(err.to_string().contains("reservation changed"), "{name} {during}: {err:#}");
            assert_nothing_written(&st, d.path());
        }
    }
}

#[tokio::test]
async fn stale_transfer_approval_stops_every_write() {
    for change in ["reused name", "project", "account", "session", "generation"] {
        let (d, st, sink, t, _, grant) = transferred_fixture();
        let args = json!({});
        let request = crate::mcp::tools::call(&st, &grant, "open_pr", &args);
        let answer = async {
            let card = next_card(&st).await;
            let update = |sql: &str| {
                st.store.conn().execute(&format!("UPDATE threads SET {sql} WHERE id=?1"), [&t.id]).unwrap();
            };
            match change {
                "reused name" => fs::write(d.path().join("reassigned"), "").unwrap(),
                "project" => retarget(&st, &t, "org/demo"),
                "account" => update("account_id='other'"),
                "session" => update("session_id='other'"),
                _ => update("generation=generation+1"),
            }
            coordinator::answer_decision(st.clone(), sink, &card.id, "Allow").await.unwrap();
        };
        let (reply, _) = tokio::join!(biased; request, answer);
        let err = reply.unwrap_err();
        // A new generation drops the old run's question, so publication never starts.
        let (expected, review_status) = match change {
            "reused name" => ("Cannot verify", "stale"),
            "generation" => ("declined", "passed"),
            _ => ("changed", "stale"),
        };
        assert!(err.to_string().contains(expected), "{change}: {err:#}");
        assert_nothing_written(&st, d.path());
        let items = st.store.items(&t.id, None).unwrap();
        let review = items.iter().rev().find(|i| i.kind == "review").unwrap();
        assert_eq!(review.status.as_deref(), Some(review_status), "{change}");
    }
}

#[tokio::test]
async fn moved_repository_push_is_addressed_to_the_verified_name() {
    let (_d, st, sink, t, _, _) = moved_fixture();
    let approved = review_gate(&st, &t).await.unwrap();
    // Without the local fixture remote Git refuses the https URL, after tracing it.
    let err = publish_reviewed(&st, &sink, &t, &approved, "", false, None).await.unwrap_err();
    assert!(err.to_string().contains("Git refused"), "{err:#}");
    let log = fs::read_to_string(st.paths.runtime.join("push.trace")).unwrap();
    assert!(log.contains("https://github.com/new-org/demo.git"), "{log}");
    assert!(!log.contains("https://github.com/org/demo.git"), "{log}");
}

#[tokio::test]
async fn only_empty_creation_or_one_expected_draft_can_reach_git_push() {
    let draft = json!({"html_url":URL,"state":"open","draft":true,
        "head":{"repo":{"id":123,"full_name":"org/demo"},"ref":"codex/task"},
        "base":{"repo":{"id":123,"full_name":"org/demo"},"ref":"main"}});
    let mut ready = draft.clone();
    ready["draft"] = json!(false);
    let mut other = draft.clone();
    other["base"]["ref"] = json!("release");
    let mut fork = draft.clone();
    fork["head"]["repo"]["full_name"] = json!("fork/demo");
    let mut reused = draft.clone();
    reused["base"]["repo"]["id"] = json!(999);
    let mut unexpected = draft.clone();
    unexpected["html_url"] = json!("https://github.com/org/demo/pull/8");
    for (update, response, reaches_push) in [
        (false, json!([ready]), false),
        (false, json!([draft]), false),
        (false, json!({"error":"unknown"}), false),
        (true, json!([]), false),
        // An existing PR may already be ready for review (Council marks reviewed PRs ready).
        (true, json!([ready]), true),
        (true, json!([draft, other]), false),
        (true, json!([other]), false),
        (true, json!([fork]), false),
        (true, json!([reused]), false),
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
            let card = next_card(&st).await;
            for field in ["org/demo", "repository ID 123", "codex/task", "main", &sha, "Proposed draft"] {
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

/// Work from this computer is pushed for a cloud review through the checked publication push:
/// only when Council may write to GitHub without asking, that exact commit, its own branch, to the
/// reserved repository, never forced.
#[tokio::test]
async fn local_work_is_pushed_for_a_cloud_review_only_with_writes_allowed() {
    let (d, st, _sink, t, _) = local_fixture();
    let wt = d.path().join("worker");
    let bare = st.paths.runtime.join("test-origin.git");
    git::git(&wt, &["init", "--bare", bare.to_str().unwrap()]).unwrap();
    git::git(&wt, &["commit", "--allow-empty", "-qm", "work"]).unwrap();
    let sha = publication::local_head(&t).unwrap();
    fs::write(d.path().join("head"), &sha).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.github_enabled = true;
        s.github_confirm_writes = true;
    }
    let err = crate::projects::autopilot::push_for_review(&st, &t, &sha).await.unwrap_err();
    assert!(err.to_string().contains("asks before writing to GitHub"), "{err:#}");
    assert!(git::git(&bare, &["rev-parse", "--verify", "refs/heads/codex/task"]).is_err());
    st.settings.write().unwrap().github_confirm_writes = false;
    crate::projects::autopilot::push_for_review(&st, &t, &sha).await.unwrap();
    assert_eq!(git::git(&bare, &["rev-parse", "refs/heads/codex/task"]).unwrap().trim(), sha);
    // Cloud work is never pushed from here.
    let mut cloud = t.clone();
    cloud.cloud = true;
    assert!(crate::projects::autopilot::push_for_review(&st, &cloud, &sha).await.is_err());
}

/// A reviewed worker whose repository merges pull requests that carry `cleared`.
pub(super) fn clearing_fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Thread, String) {
    let (d, st, sink, t, _) = local_fixture();
    {
        let mut s = st.settings.write().unwrap();
        s.github_enabled = true;
        s.notifications = false;
    }
    let root = d.path();
    git::git(root, &["init", "-q", "--bare", st.paths.runtime.join("test-origin.git").to_str().unwrap()]).unwrap();
    fs::write(root.join("race"), "stable").unwrap();
    fs::write(root.join("uses-cleared"), "").unwrap();
    let sha = reviewed_commit(&d, &st, &t);
    (d, st, sink, t, sha)
}

/// Commit, record a pass for it and let GitHub report it as the head.
pub(super) fn reviewed_commit(d: &tempfile::TempDir, st: &AppState, t: &Thread) -> String {
    git::git(&d.path().join("worker"), &["commit", "--allow-empty", "-qm", "work"]).unwrap();
    let sha = publication::local_head(t).unwrap();
    verdict(st, t, &sha, true);
    fs::write(d.path().join("head"), &sha).unwrap();
    sha
}

pub(super) fn label_writes(root: &Path) -> Vec<String> {
    fs::read_to_string(root.join("label-writes")).unwrap_or_default().lines().map(String::from).collect()
}

pub(super) fn cleared(root: &Path) -> bool {
    root.join("labels").exists()
}

pub(super) fn said(st: &AppState, t: &Thread, text: &str) -> bool {
    st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "system" && i.text.contains(text))
}

pub(super) async fn publish(st: &AppState, sink: &Sink, t: &Thread) -> Result<String> {
    let t = st.store.thread(&t.id).unwrap();
    let approved = review_gate(st, &t).await?;
    publish_reviewed(st, sink, &t, &approved, "Work", false, t.pr_url.as_deref()).await
}

#[tokio::test]
async fn a_reviewed_pull_request_is_cleared_for_its_own_commit_only() {
    let (d, st, sink, t, first) = clearing_fixture();
    let root = d.path();
    assert_eq!(publish(&st, &sink, &t).await.unwrap(), URL);
    assert!(cleared(root) && root.join("readied").exists());
    assert_eq!(label_writes(root), [format!("POST {first}")]);
    assert!(said(&st, &t, "Added `cleared`"));
    // The same commit again changes nothing.
    publish(&st, &sink, &t).await.unwrap();
    assert_eq!(label_writes(root).len(), 1);

    // A new reviewed commit: the label comes off before the push and goes on again for the new head.
    let second = reviewed_commit(&d, &st, &t);
    fs::write(root.join("head"), &first).unwrap();
    // The fake's head moves only when told to, so this push ends as unverified, without the label.
    assert!(publish(&st, &sink, &t).await.is_err());
    assert!(!cleared(root));
    assert_eq!(label_writes(root)[1..], [format!("DELETE {first}")]);
    verdict(&st, &t, &second, true);
    fs::write(root.join("head"), &second).unwrap();
    publish(&st, &sink, &t).await.unwrap();
    assert_eq!(label_writes(root)[2..], [format!("POST {second}")]);
}

#[tokio::test]
async fn a_repository_without_the_label_never_gets_it() {
    let (d, st, sink, t, _) = clearing_fixture();
    fs::remove_file(d.path().join("uses-cleared")).unwrap();
    assert_eq!(publish(&st, &sink, &t).await.unwrap(), URL);
    assert!(d.path().join("readied").exists());
    assert!(label_writes(d.path()).is_empty() && !said(&st, &t, "`cleared`"));
}

#[tokio::test]
async fn a_push_or_an_unclear_answer_while_clearing_takes_the_label_off() {
    for (race, can_remove) in [("push-at-label", true), ("lose-label", true), ("push-at-label", false)] {
        let (d, st, sink, t, _) = clearing_fixture();
        let root = d.path();
        fs::write(root.join(race), "").unwrap();
        if !can_remove {
            fs::write(root.join("keep-label"), "").unwrap();
        }
        // The pull request itself was published and verified.
        assert_eq!(publish(&st, &sink, &t).await.unwrap(), URL);
        assert_eq!(cleared(root), !can_remove, "{race}");
        assert!(said(&st, &t, "for merging"), "{race}");
        assert_eq!(said(&st, &t, "Council couldn't confirm that `cleared` is off"), !can_remove, "{race}");
    }
}

#[tokio::test]
async fn a_later_failed_review_takes_the_label_off_the_same_commit_only() {
    let (d, st, sink, t, sha) = clearing_fixture();
    let root = d.path();
    publish(&st, &sink, &t).await.unwrap();
    let t = st.store.thread(&t.id).unwrap();
    // Another commit was turned down: the cleared one still holds.
    publication::withdraw_clearance(&st, &sink, &t, &"c".repeat(40), publication::Withdrawn::FailedReview).await;
    assert!(cleared(root));
    let reviewer = st.store.create_thread(&t.project_id, "Review", "task", "claude", "a", None, "read_only", "user").unwrap();
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: reviewer.id, project_id: t.project_id.clone() };
    crate::mcp::tools::call(&st, &grant, "record_review", &json!({"id":t.id,"passed":false,"summary":"broken","expected_sha":sha})).await.unwrap();
    assert!(!cleared(root));
    assert!(said(&st, &t, "Took `cleared` off"));
}

#[tokio::test]
async fn requested_visual_changes_take_the_label_off() {
    let (d, st, sink, t, sha) = clearing_fixture();
    signoff(&st, &t, &sha);
    publish(&st, &sink, &t).await.unwrap();
    assert!(cleared(d.path()));
    let card = request_final(&st, &t, &sha);
    coordinator::answer_decision(st.clone(), sink, &card, "Request changes").await.unwrap_or_default();
    assert!(!cleared(d.path()));
}

/// GitHub's own form of a time so many minutes ago.
fn minutes_ago(minutes: i64) -> String {
    let out = std::process::Command::new("date").args(["-u", "-d", &format!("-{minutes} minutes"), "+%Y-%m-%dT%H:%M:%SZ"]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A repository whose robot refuses `cleared` on a commit pushed less than 10 minutes ago.
fn strict_robot(root: &Path, pushed: i64) {
    fs::write(root.join("robot"), "#!/bin/bash\n# CLEAR_WINDOW=99 is a comment\nCLEAR_WINDOW=${CLEAR_WINDOW:-10}   # minutes\n").unwrap();
    fs::write(root.join("pushed"), minutes_ago(pushed)).unwrap();
}

/// So many minutes go by.
async fn later(root: &Path, st: &Arc<AppState>, sink: &Sink, sha: &str, minutes: i64) {
    st.store.conn().execute(
        "UPDATE autopilot_actions SET detail=json_set(detail,'$.until',json_extract(detail,'$.until')-?2) WHERE sha=?1 AND action='clear-wait'",
        rusqlite::params![sha, minutes * 60_000],
    ).unwrap();
    if root.join("pushed").exists() {
        fs::write(root.join("pushed"), minutes_ago(minutes)).unwrap();
    }
    st.claude_polls.lock().unwrap().clear();
    clear_sweep::run(st, sink).await;
}

#[tokio::test]
async fn a_commit_too_new_for_the_robot_is_cleared_when_its_time_has_come() {
    // Also where Council may not write by itself: publishing this commit was somebody's decision.
    for asks_first in [false, true] {
        let (d, st, sink, t, sha) = clearing_fixture();
        let root = d.path();
        strict_robot(root, 0);
        {
            let mut s = st.settings.write().unwrap();
            s.github_confirm_writes = asks_first;
            s.autonomous_handoffs = !asks_first;
        }
        publish(&st, &sink, &t).await.unwrap();
        assert!(!cleared(root) && label_writes(root).is_empty() && root.join("readied").exists());
        assert!(said(&st, &t, "less than 10 minutes ago, so Council adds it by itself in about 11 minutes"));
        st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
        let now = st.store.thread(&t.id).unwrap();
        let facts = publication_facts(&st, &now).await;
        assert!(facts["github_now"].as_str().unwrap().contains("Council adds the label by itself"), "{facts}");
        // Too early, by Council's own reckoning and by GitHub's.
        later(root, &st, &sink, &sha, 9).await;
        assert!(label_writes(root).is_empty());
        later(root, &st, &sink, &sha, 12).await;
        assert_eq!(label_writes(root), [format!("POST {sha}")], "{:?}", st.store.items(&t.id, None).unwrap());
        // Settled like any other: nothing is left to wait for, and the review still stands.
        assert!(autopilot::clear_wait(&st, &t.id, &sha).is_none() && autopilot::cleared(&st, &t.id, &sha));
        assert!(!said(&st, &t, "is open without `cleared`"));
    }
}

#[tokio::test]
async fn a_commit_old_enough_for_the_robot_is_cleared_at_once() {
    let (d, st, sink, t, sha) = clearing_fixture();
    strict_robot(d.path(), 12);
    publish(&st, &sink, &t).await.unwrap();
    assert_eq!(label_writes(d.path()), [format!("POST {sha}")]);
}

/// GitHub's log can lag behind a push. That counts as a push just now, but only once.
#[tokio::test]
async fn a_push_that_github_never_logs_waits_only_once() {
    let (d, st, sink, t, sha) = clearing_fixture();
    let root = d.path();
    strict_robot(root, 0);
    fs::remove_file(root.join("pushed")).unwrap();
    st.settings.write().unwrap().autonomous_handoffs = true;
    publish(&st, &sink, &t).await.unwrap();
    st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
    later(root, &st, &sink, &sha, 5).await;
    assert!(!cleared(root));
    later(root, &st, &sink, &sha, 12).await;
    assert!(cleared(root));
}

#[tokio::test]
async fn what_happens_during_the_wait_still_counts() {
    for case in ["message", "failed review", "hold", "ask first", "taken over"] {
        let (d, st, sink, t, sha) = clearing_fixture();
        let root = d.path();
        strict_robot(root, 0);
        {
            let mut s = st.settings.write().unwrap();
            s.github_confirm_writes = false;
            s.autonomous_handoffs = true;
        }
        publish(&st, &sink, &t).await.unwrap();
        st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        match case {
            "message" => { st.store.add_item(&t.id, "user", "You", "Fix the jump first", None, None, None).unwrap(); }
            "failed review" => {
                verdict(&st, &t, &sha, false);
                publication::withdraw_clearance(&st, &sink, &t, &sha, publication::Withdrawn::FailedReview).await;
                assert!(autopilot::clear_wait(&st, &t.id, &sha).is_none());
            }
            "hold" => auto_publish::set_aside(&st, &t.id, "wait for the user").unwrap(),
            "ask first" => st.settings.write().unwrap().github_confirm_writes = true,
            _ => fs::write(root.join("head"), "b".repeat(40)).unwrap(),
        }
        later(root, &st, &sink, &sha, 12).await;
        assert!(!cleared(root) && label_writes(root).is_empty(), "{case}");
    }
}

/// The pass itself, on a commit that the worker has just pushed.
#[tokio::test]
async fn a_pass_on_a_new_push_says_that_nothing_more_is_needed() {
    let (d, st, sink, t, _) = clearing_fixture();
    let root = d.path();
    publish(&st, &sink, &t).await.unwrap();
    let t = st.store.thread(&t.id).unwrap();
    fs::remove_file(root.join("labels")).unwrap();
    reviewed_commit(&d, &st, &t);
    st.settings.write().unwrap().github_confirm_writes = false;
    strict_robot(root, 4);
    let text = publication::clear_reviewed(&st, &sink, &t).await.unwrap();
    assert!(text.contains("in about 7 minutes") && text.contains("needs no new review"), "{text}");
    assert!(!cleared(root));
    // Whether there is such a rule can't be read: it isn't cleared blindly.
    fs::write(root.join("fail-robot"), "").unwrap();
    assert!(publication::clear_reviewed(&st, &sink, &t).await.unwrap().contains("Couldn't clear"));
    assert!(!cleared(root));
}

/// A worker's own later push: once that commit passes review, Council clears it without open_pr.
#[tokio::test]
async fn a_pull_request_already_at_the_reviewed_commit_is_cleared_after_the_pass() {
    let (d, st, sink, t, _) = clearing_fixture();
    let root = d.path();
    assert_eq!(publication::clear_reviewed(&st, &sink, &t).await.unwrap(), "", "no pull request yet");
    publish(&st, &sink, &t).await.unwrap();
    let t = st.store.thread(&t.id).unwrap();
    let old = fs::read_to_string(root.join("head")).unwrap();
    let new = reviewed_commit(&d, &st, &t);
    fs::remove_file(root.join("labels")).unwrap();
    // Still at the old commit on GitHub: only open_pr can publish the new one.
    fs::write(root.join("head"), &old).unwrap();
    assert!(publication::clear_reviewed(&st, &sink, &t).await.unwrap().contains("call open_pr"));
    assert!(!cleared(root));
    fs::write(root.join("head"), &new).unwrap();
    // With "Ask before changing GitHub" on, Council never does this by itself.
    st.settings.write().unwrap().github_confirm_writes = true;
    assert_eq!(publication::clear_reviewed(&st, &sink, &t).await.unwrap(), "");
    assert!(!cleared(root));
    st.settings.write().unwrap().github_confirm_writes = false;
    assert!(publication::clear_reviewed(&st, &sink, &t).await.unwrap().contains("Added `cleared`"));
    assert!(cleared(root));
    // A commit whose latest review failed is never cleared.
    fs::remove_file(root.join("labels")).unwrap();
    verdict(&st, &t, &new, false);
    assert!(publication::clear_reviewed(&st, &sink, &t).await.is_err());
    assert!(!cleared(root));
}

async fn ask_label(st: &Arc<AppState>, t: &Thread, label: &str) -> Result<String> {
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, thread_id: t.id.clone(), project_id: t.project_id.clone() };
    st.settings.write().unwrap().github_confirm_writes = false;
    crate::mcp::tools::call(st, &grant, "github_issue_update", &json!({"number":7,"add_labels":[label]})).await
}

/// Real gh reads `--add-label` as CSV, so `"cleared"` in quotes and `cleared\nx` both mean cleared.
#[tokio::test]
async fn a_label_that_gh_would_read_as_another_is_refused() {
    let mut passed = vec![];
    for label in ["\"cleared\"", "cleared\nx", "\"cleared\",bug"] {
        let (d, st, _sink, t, _) = clearing_fixture();
        let log = d.path().join("gh-args");
        let gh = d.path().join("gh-log");
        fs::write(&gh, format!("#!/bin/sh\nprintf '%s|' \"$@\" >> {0}\necho >> {0}\n[ \"$1 $2\" = 'label list' ] && echo '[{{\"name\":\"cleared\"}}]'\nexit 0\n", log.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        st.settings.write().unwrap().gh_path = gh.display().to_string();
        let out = ask_label(&st, &t, label).await;
        println!("{label:?}: {out:?}\n{}", fs::read_to_string(&log).unwrap_or_default());
        if out.is_ok() { passed.push(label); }
    }
    assert!(passed.is_empty(), "reached gh issue edit: {passed:?}");
}

#[tokio::test]
async fn a_refused_request_does_not_create_the_label() {
    let (d, st, _sink, t, _) = clearing_fixture();
    let log = d.path().join("gh-args");
    let gh = d.path().join("gh-log");
    fs::write(&gh, format!("#!/bin/sh\nprintf '%s|' \"$@\" >> {0}\necho >> {0}\n[ \"$1 $2\" = 'label list' ] && echo '[]'\nexit 0\n", log.display())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    st.settings.write().unwrap().gh_path = gh.display().to_string();
    assert!(ask_label(&st, &t, "cleared").await.is_err());
    let calls = fs::read_to_string(&log).unwrap_or_default();
    assert!(!calls.contains("label|create|cleared"), "{calls}");
}

/// The review of the cleared commit fails after the worker has started on its next commit.
#[tokio::test]
async fn a_late_failed_review_clears_the_label_of_the_commit_github_has() {
    let (d, st, sink, t, sha) = clearing_fixture();
    publish(&st, &sink, &t).await.unwrap();
    let t = st.store.thread(&t.id).unwrap();
    git::git(&d.path().join("worker"), &["commit", "--allow-empty", "-qm", "next"]).unwrap();
    let reviewer = st.store.create_thread(&t.project_id, "Review", "task", "claude", "a", None, "read_only", "user").unwrap();
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: reviewer.id, project_id: t.project_id.clone() };
    let out = crate::mcp::tools::call(&st, &grant, "record_review", &json!({"id":t.id,"passed":false,"summary":"broken","expected_sha":sha})).await;
    println!("{out:?}");
    assert!(!cleared(d.path()), "GitHub's head is still the commit that just failed, and it is still cleared");
}

#[tokio::test]
async fn requested_visual_changes_count_after_the_worker_moved_on() {
    let (d, st, sink, t, sha) = clearing_fixture();
    signoff(&st, &t, &sha);
    publish(&st, &sink, &t).await.unwrap();
    let card = request_final(&st, &t, &sha);
    git::git(&d.path().join("worker"), &["commit", "--allow-empty", "-qm", "next"]).unwrap();
    let _ = coordinator::answer_decision(st.clone(), sink, &card, "Request changes").await;
    assert!(!cleared(d.path()), "the user turned down the commit GitHub has, and it is still cleared");
}

/// A commit that waits for a new visual approval can't be published, so it isn't cleared either.
#[tokio::test]
async fn a_new_visual_request_takes_the_label_off() {
    let (d, st, sink, t, sha) = clearing_fixture();
    signoff(&st, &t, &sha);
    publish(&st, &sink, &t).await.unwrap();
    st.store.add_visual(crate::store::NewVisual {
        id: "new", project_id: &t.project_id, thread_id: Some(&t.id), kind: "final",
        caption: "New", file: "new", mime: "image/png", by_label: "Worker", by_backend: "claude",
    }).unwrap();
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: t.id.clone(), project_id: t.project_id.clone() };
    let args = json!({"question":"Approve?", "images":["new"]});
    let request = crate::mcp::tools::call(&st, &grant, "request_visual_signoff", &args);
    let answer = async {
        let card = next_card(&st).await;
        for _ in 0..500 {
            if !cleared(d.path()) { break }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!cleared(d.path()), "off while the user hasn't answered");
        coordinator::answer_decision(st.clone(), sink.clone(), &card.id, "Approve").await.unwrap();
    };
    let (reply, _) = tokio::join!(request, answer);
    reply.unwrap();
    publish(&st, &sink, &t).await.unwrap();
    assert!(cleared(d.path()), "publishing again clears it");
}

/// GitHub is away when a review fails: Council keeps trying, and says so if it never gets there.
#[tokio::test]
async fn a_failed_review_takes_the_label_off_once_github_is_back() {
    for (failures, ends_off) in [("2", true), ("9", false)] {
        let (d, st, sink, t, sha) = clearing_fixture();
        publish(&st, &sink, &t).await.unwrap();
        let t = st.store.thread(&t.id).unwrap();
        fs::write(d.path().join("fail-views"), failures).unwrap();
        verdict(&st, &t, &sha, false);
        publication::withdraw_clearance(&st, &sink, &t, &sha, publication::Withdrawn::FailedReview).await;
        assert!(cleared(d.path()) && said(&st, &t, "Council keeps trying"));
        let text = if ends_off { "Took `cleared` off" } else { "Council couldn't check that `cleared` is off" };
        for _ in 0..800 {
            if said(&st, &t, text) { break }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(said(&st, &t, text));
        assert_eq!(cleared(d.path()), !ends_off);
    }
}

/// Somebody put the pull request back to draft to hold it: a later pass leaves it alone.
#[tokio::test]
async fn a_pull_request_put_back_to_draft_is_not_cleared_by_a_pass() {
    let (d, st, sink, t, _) = clearing_fixture();
    publish(&st, &sink, &t).await.unwrap();
    let t = st.store.thread(&t.id).unwrap();
    fs::remove_file(d.path().join("labels")).unwrap();
    fs::write(d.path().join("redrafted"), "").unwrap();
    assert!(publication::clear_reviewed(&st, &sink, &t).await.unwrap().contains("back to draft"));
    assert!(!cleared(d.path()));
}

/// Already labelled, and the label can't be confirmed for this commit: what is said and left behind.
#[tokio::test]
async fn a_label_already_on_comes_off_when_verification_fails() {
    let (d, st, _sink, t, sha) = clearing_fixture();
    let root = d.path();
    fs::write(root.join("created"), "codex/task").unwrap();
    fs::write(root.join("labels"), "cleared").unwrap();
    fs::write(root.join("head"), "b".repeat(40)).unwrap();
    let e = crate::github::clearance::add(&st, "org/demo", URL, t.branch.as_deref().unwrap(), "main", &sha, false, &|| Ok(())).await;
    println!("{e:?}; cleared: {}", cleared(root));
    assert!(e.is_err() && !cleared(root), "the caller now says GitHub won't merge it by itself");
}

/// GitHub is away for a moment while the user turns the visuals down.
#[tokio::test]
async fn requested_visual_changes_count_with_github_away() {
    let (d, st, sink, t, sha) = clearing_fixture();
    signoff(&st, &t, &sha);
    publish(&st, &sink, &t).await.unwrap();
    let card = request_final(&st, &t, &sha);
    fs::write(d.path().join("fail-views"), "1").unwrap();
    let _ = coordinator::answer_decision(st.clone(), sink, &card, "Request changes").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!cleared(d.path()));
}

/// A retry must not take off a label that a new pass has earned.
#[tokio::test]
async fn a_retry_leaves_a_newly_passed_commit_alone() {
    let (d, st, sink, t, sha) = clearing_fixture();
    publish(&st, &sink, &t).await.unwrap();
    let t = st.store.thread(&t.id).unwrap();
    verdict(&st, &t, &sha, false);
    fs::write(d.path().join("fail-views"), "1").unwrap();
    publication::withdraw_clearance(&st, &sink, &t, &sha, publication::Withdrawn::FailedReview).await;
    verdict(&st, &t, &sha, true);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(cleared(d.path()));
}

/// A comment that merely starts with "labels" and has "=" and a comma.
#[tokio::test]
async fn an_ordinary_comment_is_not_a_label() {
    let (_d, st, _sink, _t, _) = clearing_fixture();
    st.settings.write().unwrap().github_confirm_writes = false;
    let ch = crate::github::IssueChange { comment: Some("labels = bug, ui are both fine here".into()), ..Default::default() };
    let out = crate::github::update_issue(&st, "org/demo", 7, &ch).await;
    println!("{out:?}");
    let e = format!("{:#}", out.err().map(|e| e.to_string()).unwrap_or_default());
    assert!(!e.contains("A label can't contain"), "{e}");
}

/// A done worker whose pull request an older Council opened as a draft and never cleared. Its
/// checkout is gone, and it started before handoffs were on.
pub(super) async fn old_pull_request() -> (tempfile::TempDir, Arc<AppState>, Sink, Thread, String) {
    let (d, st, sink, t, sha) = clearing_fixture();
    let root = d.path();
    let label = fs::read(root.join("uses-cleared")).unwrap();
    fs::remove_file(root.join("uses-cleared")).unwrap();
    publish(&st, &sink, &t).await.unwrap();
    fs::write(root.join("uses-cleared"), label).unwrap();
    fs::remove_file(root.join("readied")).unwrap();
    st.settings.write().unwrap().autonomous_handoffs = true;
    autopilot::sync_enabled(&st);
    st.store.conn().execute("UPDATE threads SET status='done', started_at=1 WHERE id=?1", [&t.id]).unwrap();
    fs::remove_dir_all(root.join("worker")).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    (d, st, sink, t, sha)
}

#[tokio::test]
async fn an_old_pull_request_is_cleared_once_while_its_review_covers_its_head() {
    let (d, st, sink, t, sha) = old_pull_request().await;
    let root = d.path();
    clear_sweep::run(&st, &sink).await;
    assert!(cleared(root) && root.join("readied").exists(), "{:?}", st.store.items(&t.id, None).unwrap());
    assert_eq!(label_writes(root), [format!("POST {sha}")]);
    assert!(said(&st, &t, "its earlier review still covers"));
    // Somebody takes it off: it stays off, also after a restart, and that is said once.
    assert!(!said(&st, &t, "Somebody took `cleared` off"));
    fs::remove_file(root.join("labels")).unwrap();
    for _ in 0..2 {
        st.claude_polls.lock().unwrap().clear();
        clear_sweep::run(&st, &sink).await;
    }
    assert!(!cleared(root));
    let told = st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains("Somebody took `cleared` off")).count();
    assert_eq!(told, 1);
    // That holds for this commit only. A later one was never reviewed, which is said once.
    assert!(!said(&st, &t, "is open without `cleared`"));
    let new = "b".repeat(40);
    fs::write(root.join("head"), &new).unwrap();
    for _ in 0..2 {
        st.claude_polls.lock().unwrap().clear();
        clear_sweep::run(&st, &sink).await;
    }
    assert!(!cleared(root));
    let told = st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains("is open without `cleared`") && i.text.contains(&new)).count();
    assert_eq!(told, 1);
}

#[tokio::test]
async fn an_old_pull_request_is_left_alone_without_leave_or_evidence() {
    for case in ["ask first", "handoffs off", "held", "put back to draft", "merged", "new commit", "labelled new commit", "failed review", "archived", "turned down unrecorded"] {
        let (d, st, sink, t, sha) = old_pull_request().await;
        let root = d.path();
        let mut told = false;
        match case {
            "ask first" => st.settings.write().unwrap().github_confirm_writes = true,
            "handoffs off" => st.settings.write().unwrap().autonomous_handoffs = false,
            "held" => fs::write(root.join("labels"), "hold").unwrap(),
            "put back to draft" => fs::write(root.join("redrafted"), "").unwrap(),
            "merged" => fs::write(root.join("merged"), "").unwrap(),
            "new commit" => { fs::write(root.join("head"), "b".repeat(40)).unwrap(); told = true }
            "labelled new commit" => {
                fs::write(root.join("head"), "b".repeat(40)).unwrap();
                fs::write(root.join("labels"), "cleared").unwrap();
            }
            "failed review" => { verdict(&st, &t, &sha, false); told = true }
            "archived" => {
                crate::orchestration::archive::archive(&st.store.conn(), &t.project_id, &[t.id.clone()], "old", crate::store::now_ms()).unwrap();
                told = true
            }
            // GitHub was away, so the failed verdict itself wasn't kept.
            _ => publication::withdraw_clearance(&st, &sink, &t, &sha, publication::Withdrawn::FailedReview).await,
        }
        for _ in 0..2 {
            clear_sweep::run(&st, &sink).await;
            st.claude_polls.lock().unwrap().clear();
        }
        assert!(label_writes(root).is_empty() && !root.join("readied").exists(), "{case}");
        let notes = st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains("is open without `cleared`")).count();
        assert_eq!(notes, usize::from(told), "{case}");
    }
}

/// The commit at the head was never reviewed: once it is, Council clears it by itself.
#[tokio::test]
async fn an_old_pull_request_is_cleared_after_its_new_review() {
    let (d, st, sink, t, _) = old_pull_request().await;
    let new = "b".repeat(40);
    fs::write(d.path().join("head"), &new).unwrap();
    clear_sweep::run(&st, &sink).await;
    assert!(!cleared(d.path()) && said(&st, &t, "is open without `cleared`"));
    verdict(&st, &t, &new, true);
    clear_sweep::run(&st, &sink).await;
    assert_eq!(label_writes(d.path()), [format!("POST {new}")]);
}

/// GitHub merged the commit before Council could take the label off: that is said, not passed over.
#[tokio::test]
async fn a_withdrawal_that_comes_too_late_is_reported() {
    for (after, text) in [("merged", "was already merged"), ("unlabelled", "isn't cleared at")] {
        let (d, st, sink, t, sha) = clearing_fixture();
        let root = d.path();
        publish(&st, &sink, &t).await.unwrap();
        let t = st.store.thread(&t.id).unwrap();
        fs::write(root.join("fail-views"), "1").unwrap();
        publication::withdraw_clearance(&st, &sink, &t, &sha, publication::Withdrawn::FailedReview).await;
        if after == "merged" { fs::write(root.join("merged"), "").unwrap() } else { fs::remove_file(root.join("labels")).unwrap() }
        for _ in 0..800 {
            if said(&st, &t, text) { break }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(said(&st, &t, text), "{after}");
    }
}

/// The worker was asked for more after the pass, so the commit at the head is about to be replaced.
#[tokio::test]
async fn a_commit_that_its_worker_is_replacing_is_not_cleared() {
    for (case, why) in [
        ("message", "was sent a message after its latest review"),
        ("instruction", "was sent a message after its latest review"),
        ("new commit", "checkout is at another commit"),
        ("unsaved work", "checkout has uncommitted changes"),
        ("same commit", ""),
    ] {
        let (d, st, sink, t, sha) = old_pull_request().await;
        let root = d.path();
        let worker = root.join("worker");
        if !matches!(case, "message" | "instruction") {
            git::git(&root.join("repo"), &["worktree", "prune"]).unwrap();
            git::git(&root.join("repo"), &["worktree", "add", "-q", worker.to_str().unwrap(), "codex/task"]).unwrap();
        }
        match case {
            "message" => { st.store.add_item(&t.id, "user", "You", "Fix the jump first", None, None, None).unwrap(); }
            "instruction" => {
                let mut c = st.store.conn();
                let req = instructions::Request { sender: "coordinator", text: "Fix the jump first", ..Default::default() };
                instructions::issue_in(&mut c, &t, &req, crate::store::now_ms()).unwrap();
            }
            "new commit" => { git::git(&worker, &["commit", "--allow-empty", "-qm", "fix the jump"]).unwrap(); }
            "unsaved work" => fs::write(worker.join("jump.txt"), "half done").unwrap(),
            _ => {}
        }
        clear_sweep::run(&st, &sink).await;
        assert_eq!(cleared(root), why.is_empty(), "{case}");
        assert!(why.is_empty() || said(&st, &t, why), "{case}: {:?}", st.store.items(&t.id, None).unwrap());
        // The commit passes again after the message, so it is what was asked for.
        if case == "message" {
            verdict(&st, &t, &sha, true);
            clear_sweep::run(&st, &sink).await;
            assert!(cleared(root));
        }
    }
}

/// open_pr or a pass clears the same commit while the sweep is at it.
#[tokio::test(flavor = "multi_thread")]
async fn two_clearings_at_once_leave_the_label_on() {
    use std::os::unix::fs::PermissionsExt;
    let (d, st, sink, t, sha) = old_pull_request().await;
    let real = st.settings().gh_path.clone();
    let wrap = d.path().join("gh-slow");
    fs::write(&wrap, format!("#!/bin/sh\n\"{real}\" \"$@\"; r=$?\ncase \"$*\" in *'--method POST'*) touch {0}/posted; sleep 1;; esac\nexit $r\n", d.path().display())).unwrap();
    fs::set_permissions(&wrap, fs::Permissions::from_mode(0o755)).unwrap();
    st.settings.write().unwrap().gh_path = wrap.display().to_string();
    let sweep = clear_sweep::run(&st, &sink);
    let other = async {
        while !d.path().join("posted").exists() { tokio::time::sleep(Duration::from_millis(10)).await }
        // What `clear` does once its own add has succeeded.
        autopilot::settle(&st, &t.id, &sha);
    };
    tokio::join!(sweep, other);
    assert!(cleared(d.path()), "the sweep took off the label that the other one had just added, and it won't come back");
}

/// The coordinator does what the sweep's note asks for: it gets the missing visual approval.
#[tokio::test]
async fn an_old_pull_request_is_cleared_after_its_visual_approval() {
    let (d, st, sink, t, _) = old_pull_request().await;
    let root = d.path();
    git::git(&root.join("repo"), &["worktree", "prune"]).unwrap();
    git::git(&root.join("repo"), &["worktree", "add", "-q", root.join("worker").to_str().unwrap(), "codex/task"]).unwrap();
    st.store.set_thread_visual(&t.id, true).unwrap();
    clear_sweep::run(&st, &sink).await;
    assert!(!cleared(root) && said(&st, &t, "hasn't signed off the visuals yet"));
    assert!(said(&st, &t, "Council adds the label by itself once everything has passed"));
    st.store.add_visual(crate::store::NewVisual {
        id: "new", project_id: &t.project_id, thread_id: Some(&t.id), kind: "final",
        caption: "New", file: "new", mime: "image/png", by_label: "Worker", by_backend: "claude",
    }).unwrap();
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: t.id.clone(), project_id: t.project_id.clone() };
    let args = json!({"question":"Approve?", "images":["new"]});
    let request = crate::mcp::tools::call(&st, &grant, "request_visual_signoff", &args);
    let answer = async {
        let card = next_card(&st).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        coordinator::answer_decision(st.clone(), sink.clone(), &card.id, "Approve").await.unwrap();
    };
    let (reply, _) = tokio::join!(request, answer);
    reply.unwrap();
    // Its turn ends. The new sign-off is looked at right away.
    st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
    clear_sweep::run(&st, &sink).await;
    assert!(cleared(root), "everything has passed for this commit");
}

/// A review fails, a later one passes the same commit.
#[tokio::test]
async fn an_old_pull_request_is_cleared_when_it_passes_after_a_failure() {
    let (d, st, sink, t, sha) = old_pull_request().await;
    let root = d.path();
    git::git(&root.join("repo"), &["worktree", "prune"]).unwrap();
    git::git(&root.join("repo"), &["worktree", "add", "-q", root.join("worker").to_str().unwrap(), "codex/task"]).unwrap();
    let reviewer = st.store.create_thread(&t.project_id, "Review", "task", "claude", "a", None, "read_only", "user").unwrap();
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: reviewer.id, project_id: t.project_id.clone() };
    // Twice: the second time the label was on, and Council took it off itself.
    for round in 0..2 {
        for passed in [false, true] {
            st.settings.write().unwrap().autonomous_handoffs = false;
            // Without leave to write, the pass itself clears nothing: that is left to the sweep.
            st.settings.write().unwrap().github_confirm_writes = true;
            crate::mcp::tools::call(&st, &grant, "record_review", &json!({"id":t.id,"passed":passed,"summary":"checked","expected_sha":sha})).await.unwrap();
            st.settings.write().unwrap().autonomous_handoffs = true;
            st.settings.write().unwrap().github_confirm_writes = false;
            assert!(!cleared(root));
            clear_sweep::run(&st, &sink).await;
            assert_eq!(cleared(root), passed, "round {round}");
        }
    }
}

/// The label is on, and the worker was sent a message since.
#[tokio::test]
async fn a_labelled_pull_request_is_not_reported_as_uncleared() {
    let (d, st, sink, t, _) = old_pull_request().await;
    fs::write(d.path().join("labels"), "cleared").unwrap();
    st.store.add_item(&t.id, "user", "You", "Fix the jump first", None, None, None).unwrap();
    clear_sweep::run(&st, &sink).await;
    assert!(!said(&st, &t, "is open without `cleared`"), "it has the label");
}

/// GitHub merged main into the cleared commit at Council's request and kept the label. Then a review
/// of the cleared commit fails.
#[tokio::test]
async fn a_failed_review_after_main_was_merged_in_is_not_silent() {
    let (d, st, sink, t, sha) = clearing_fixture();
    publish(&st, &sink, &t).await.unwrap();
    let t = st.store.thread(&t.id).unwrap();
    fs::write(d.path().join("head"), "d".repeat(40)).unwrap();
    verdict(&st, &t, &sha, false);
    publication::withdraw_clearance(&st, &sink, &t, &sha, publication::Withdrawn::FailedReview).await;
    assert!(!cleared(d.path()), "still cleared; items: {:?}", st.store.items(&t.id, None).unwrap().iter().map(|i| i.text.clone()).collect::<Vec<_>>());
}

/// A worker whose review passed, in a project where Council opens pull requests by itself.
/// `older`: the worker was there before Council did that.
pub(super) async fn unpublished(older: bool) -> (tempfile::TempDir, Arc<AppState>, Sink, Thread, String) {
    let (d, st, sink, t, sha) = clearing_fixture();
    st.settings.write().unwrap().autonomous_handoffs = true;
    autopilot::sync_enabled(&st);
    st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
    if !older {
        autopilot::init(&st.store.conn()).unwrap();
        st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES('','','publishes_since','0',1,1)", []).unwrap();
    }
    let t = st.store.thread(&t.id).unwrap();
    (d, st, sink, t, sha)
}

pub(super) fn creates(root: &Path) -> usize {
    fs::read_to_string(root.join("creates")).unwrap_or_default().lines().count()
}

pub(super) async fn sweep(st: &Arc<AppState>, sink: &Sink) {
    st.claude_polls.lock().unwrap().clear();
    auto_publish::run(st, sink).await;
}

#[tokio::test]
async fn reviewed_work_gets_its_pull_request_without_a_question() {
    let (d, st, sink, t, first) = unpublished(false).await;
    let root = d.path();
    assert!(auto_publish::outlook(&st, &t).contains("Council opens its pull request by itself"));
    for _ in 0..2 {
        sweep(&st, &sink).await;
    }
    let now = st.store.thread(&t.id).unwrap();
    assert_eq!((now.pr_url.as_deref(), creates(root)), (Some(URL), 1), "{:?}", st.store.items(&t.id, None).unwrap());
    assert!(cleared(root) && root.join("readied").exists());
    assert_eq!(label_writes(root), [format!("POST {first}")]);
    assert!(st.store.open_decisions().unwrap().is_empty(), "nobody is asked anything");
    let facts = publication_facts(&st, &now).await;
    assert_eq!((facts["latest_review"]["passed"].as_bool(), facts["github_now"].as_str()), (Some(true), Some("open, labelled `cleared`")));
}

#[tokio::test]
async fn work_without_leave_or_evidence_gets_no_pull_request() {
    for case in ["ask first", "handoffs off", "github off", "failed review", "new commit", "unsaved work", "asked for more", "visual", "archived", "read only", "at work", "older", "replaced", "other pull request"] {
        let (d, st, sink, t, sha) = unpublished(case == "older").await;
        let root = d.path();
        let set = |sql: &str| { st.store.conn().execute(sql, [&t.id]).unwrap(); };
        let mut told = None;
        match case {
            "ask first" => st.settings.write().unwrap().github_confirm_writes = true,
            "handoffs off" => st.settings.write().unwrap().autonomous_handoffs = false,
            "github off" => st.settings.write().unwrap().github_enabled = false,
            "failed review" => { verdict(&st, &t, &sha, false); }
            "new commit" => { git::git(&root.join("worker"), &["commit", "--allow-empty", "-qm", "next"]).unwrap(); }
            "unsaved work" => fs::write(root.join("worker/more.txt"), "half done").unwrap(),
            "asked for more" => { st.store.add_item(&t.id, "user", "You", "Fix the jump first", None, None, None).unwrap(); told = Some("was sent a message after its latest review") }
            "visual" => st.store.set_thread_visual(&t.id, true).unwrap(),
            "archived" => { crate::orchestration::archive::archive(&st.store.conn(), &t.project_id, &[t.id.clone()], "old", crate::store::now_ms()).unwrap(); }
            "read only" => set("UPDATE threads SET profile='read_only' WHERE id=?1"),
            "at work" => set("UPDATE threads SET status='working' WHERE id=?1"),
            "replaced" => {
                st.store.create_thread(&t.project_id, &format!("Work again (replaces T{})", t.number), "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
                told = Some("replaces or continues it");
            }
            "older" => told = Some("Call open_pr for it now, without asking the user"),
            _ => { fs::write(root.join("other-pr"), "").unwrap(); told = Some("already has a pull request that Council didn't open") }
        }
        for _ in 0..2 {
            sweep(&st, &sink).await;
        }
        assert!(creates(root) == 0 && st.store.thread(&t.id).unwrap().pr_url.is_none(), "{case}");
        if let Some(text) = told {
            let notes = st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains(text)).count();
            assert_eq!(notes, 1, "{case}: {:?}", st.store.items(&t.id, None).unwrap());
        }
        if case == "visual" {
            signoff(&st, &t, &sha);
            sweep(&st, &sink).await;
            assert_eq!(creates(root), 1, "approved: {:?}", st.store.items(&t.id, None).unwrap());
        }
    }
}

async fn as_coordinator(st: &Arc<AppState>, t: &Thread, tool: &str, args: serde_json::Value) -> Result<String> {
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, thread_id: "seat".into(), project_id: t.project_id.clone() };
    crate::mcp::tools::call(st, &grant, tool, &args).await
}

#[tokio::test]
async fn held_work_stays_unpublished_until_it_is_let_go() {
    let (d, st, sink, t, _) = unpublished(false).await;
    let root = d.path();
    as_coordinator(&st, &t, "hold_pr", json!({"id":t.id,"hold":true,"reason":"you want to try it first"})).await.unwrap();
    sweep(&st, &sink).await;
    let refused = as_coordinator(&st, &t, "open_pr", json!({"id":t.id})).await.unwrap_err();
    assert!(refused.to_string().contains("you want to try it first") && creates(root) == 0);
    assert!(auto_publish::outlook(&st, &t).contains("on hold"));

    as_coordinator(&st, &t, "hold_pr", json!({"id":t.id,"hold":false})).await.unwrap();
    auto_publish::run(&st, &sink).await;
    assert!(creates(root) == 1 && cleared(root));

    // Held once more: GitHub can't merge it by itself any longer, and nothing clears it.
    let said = as_coordinator(&st, &t, "hold_pr", json!({"id":t.id,"hold":true,"reason":"wait for the event"})).await.unwrap();
    assert!(said.contains("Took `cleared` off") && !cleared(root), "{said}");
    clear_sweep::run(&st, &sink).await;
    let now = st.store.thread(&t.id).unwrap();
    assert!(publication::clear_reviewed(&st, &sink, &now).await.unwrap().contains("on hold"));
    assert!(!cleared(root));
    as_coordinator(&st, &t, "hold_pr", json!({"id":t.id,"hold":false})).await.unwrap();
    clear_sweep::run(&st, &sink).await;
    assert!(cleared(root), "{:?}", st.store.items(&t.id, None).unwrap());
}

/// The hold can't reach GitHub: it is kept, and the coordinator learns that the label may still be on.
#[tokio::test]
async fn a_hold_that_cannot_reach_github_says_so() {
    let (d, st, sink, t, _) = unpublished(false).await;
    sweep(&st, &sink).await;
    fs::write(d.path().join("fail-views"), "1").unwrap();
    let e = as_coordinator(&st, &t, "hold_pr", json!({"id":t.id,"hold":true,"reason":"wait"})).await.unwrap_err();
    assert!(format!("{e:#}").contains("couldn't confirm"), "{e:#}");
    assert!(auto_publish::held(&st, &t.id).is_some());
}

#[tokio::test]
async fn work_that_is_not_needed_gets_no_pull_request() {
    let (d, st, sink, t, _) = unpublished(false).await;
    as_coordinator(&st, &t, "mark_worker_done", json!({"id":t.id,"reason":"T9 covers it","not_needed":true})).await.unwrap();
    sweep(&st, &sink).await;
    assert_eq!(creates(d.path()), 0);
}

/// Council and the coordinator get to the same work at once: one pull request, and the review of
/// it still counts.
#[tokio::test(flavor = "multi_thread")]
async fn two_publications_at_once_open_one_pull_request() {
    let (d, st, sink, t, _) = unpublished(false).await;
    let approved = review_gate(&st, &t).await.unwrap();
    let (a, b) = tokio::join!(
        publish_reviewed(&st, &sink, &t, &approved, "Work", false, None),
        publish_reviewed(&st, &sink, &t, &approved, "Work", false, None),
    );
    let refused = [a, b].into_iter().filter_map(|r| r.err()).map(|e| e.to_string()).collect::<Vec<_>>();
    assert!(refused.len() == 1 && (refused[0].contains("right now") || refused[0].contains("just been opened")), "{refused:?}");
    assert!(creates(d.path()) == 1 && cleared(d.path()));
    let now = st.store.thread(&t.id).unwrap();
    assert!(review_gate(&st, &now).await.is_ok());
}

/// GitHub is away: tried again, and the review keeps counting.
#[tokio::test]
async fn publishing_is_tried_again_after_github_was_away() {
    let (d, st, sink, t, _) = unpublished(false).await;
    fs::write(d.path().join("fail-views"), "1").unwrap();
    sweep(&st, &sink).await;
    sweep(&st, &sink).await;
    assert!(st.store.thread(&t.id).unwrap().pr_url.is_some());
    clear_sweep::run(&st, &sink).await;
    assert!(cleared(d.path()) && creates(d.path()) == 1, "{:?}", st.store.items(&t.id, None).unwrap());
}

/// A correction passes review: Council pushes it to the pull request that is already open.
#[tokio::test]
async fn a_reviewed_correction_goes_to_the_open_pull_request() {
    let (d, st, sink, t, first) = unpublished(false).await;
    let root = d.path();
    sweep(&st, &sink).await;
    let second = reviewed_commit(&d, &st, &t);
    fs::write(root.join("head"), &first).unwrap();
    sweep(&st, &sink).await;
    // The stand-in's head doesn't follow the push, so it ends unverified. The push itself went out.
    let origin = st.paths.runtime.join("test-origin.git");
    assert_eq!(git::git(&origin, &["rev-parse", "codex/task"]).unwrap().trim(), second);
    assert!(!cleared(root) && creates(root) == 1);
}

#[test]
fn the_coordinator_is_told_never_to_ask_about_pull_requests() {
    let (_d, st, _sink, t, _) = clearing_fixture();
    let p = st.store.project(&t.project_id).unwrap();
    for (confirm, handoffs, text) in [(false, true, "Council opens and updates them by itself"), (false, false, "call open_pr as soon as it is"), (true, true, "its own card")] {
        {
            let mut s = st.settings.write().unwrap();
            s.github_confirm_writes = confirm;
            s.autonomous_handoffs = handoffs;
        }
        let prompt = coordinator::prompt(&st, &p, "coordinator");
        assert!(prompt.contains(text) && !prompt.contains("{publishing}") && !prompt.contains("publication is authorized"));
        assert!(prompt.contains("never suggest that the user add `cleared`"));
    }
}

async fn publication_facts(st: &Arc<AppState>, t: &Thread) -> serde_json::Value {
    let rows: serde_json::Value = serde_json::from_str(&as_coordinator(st, t, "list_workers", json!({"search": format!("T{}", t.number)})).await.unwrap()).unwrap();
    rows["workers"].as_array().unwrap().iter().find(|r| r["id"] == t.id.as_str()).unwrap()["publication"].clone()
}

/// Somebody takes the label off to hold the pull request: nothing puts it back until it is let go,
/// and the coordinator sees it as it is.
#[tokio::test]
async fn a_label_taken_off_by_somebody_stays_off_until_it_is_let_go() {
    let (d, st, sink, t, sha) = unpublished(false).await;
    let root = d.path();
    sweep(&st, &sink).await;
    fs::remove_file(root.join("labels")).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    // Also when it passes review once more.
    verdict(&st, &t, &sha, true);
    sweep(&st, &sink).await;
    clear_sweep::run(&st, &sink).await;
    assert!(publication::clear_reviewed(&st, &sink, &t).await.unwrap().contains("Somebody took `cleared` off"));
    let said = as_coordinator(&st, &t, "open_pr", json!({"id":t.id})).await.unwrap();
    assert!(said.contains("Somebody took `cleared` off") && !cleared(root), "{said}");
    assert!(publication_facts(&st, &t).await["github_now"].as_str().unwrap().contains("somebody took it off"));
    as_coordinator(&st, &t, "hold_pr", json!({"id":t.id,"hold":false})).await.unwrap();
    clear_sweep::run(&st, &sink).await;
    assert!(cleared(root));
    // Finished work stays in the plain list for as long as its pull request is open.
    st.store.set_thread_status(&t.id, "done", None).unwrap();
    let plain = || async { serde_json::from_str::<serde_json::Value>(&as_coordinator(&st, &t, "list_workers", json!({})).await.unwrap()).unwrap() };
    let list = plain().await;
    assert_eq!((&list["workers"][0]["id"], &list["left_out"]), (&json!(t.id), &json!(null)), "{list}");
    fs::write(root.join("merged"), "").unwrap();
    assert!(publication_facts(&st, &t).await["github_now"].as_str().unwrap().contains("not open"));
    let list = plain().await;
    assert_eq!((&list["workers"], &list["left_out"]["finished"], &list["left_out"]["pull_requests"]), (&json!([]), &json!(1), &json!(null)), "{list}");
}

/// Called not needed once it could already merge: GitHub must not merge it any more.
#[tokio::test]
async fn open_work_that_is_not_needed_loses_its_label() {
    for away in [false, true] {
        let (d, st, sink, t, _) = unpublished(false).await;
        sweep(&st, &sink).await;
        assert!(cleared(d.path()));
        if away { fs::write(d.path().join("fail-views"), "1").unwrap() }
        let said = as_coordinator(&st, &t, "mark_worker_done", json!({"id":t.id,"reason":"T9 covers it","not_needed":true})).await.unwrap();
        assert!(said.contains(if away { "couldn't confirm" } else { "Took `cleared` off" }), "{said}");
        assert_eq!(cleared(d.path()), away);
        assert!(auto_publish::held(&st, &t.id).is_some());
    }
}

/// A message goes out to the worker while Council opens its pull request: it isn't cleared.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_during_publishing_keeps_the_label_off() {
    use std::os::unix::fs::PermissionsExt;
    let (d, st, sink, t, _) = unpublished(false).await;
    let root = d.path();
    let real = st.settings().gh_path.clone();
    let wrap = root.join("gh-slow");
    fs::write(&wrap, format!("#!/bin/sh\ncase \"$1 $2\" in 'pr create') touch {0}/creating; sleep 1;; esac\nexec \"{real}\" \"$@\"\n", root.display())).unwrap();
    fs::set_permissions(&wrap, fs::Permissions::from_mode(0o755)).unwrap();
    st.settings.write().unwrap().gh_path = wrap.display().to_string();
    let write = async {
        while !root.join("creating").exists() { tokio::time::sleep(Duration::from_millis(10)).await }
        st.store.add_item(&t.id, "user", "You", "Fix the jump first", None, None, None).unwrap();
    };
    tokio::join!(sweep(&st, &sink), write);
    clear_sweep::run(&st, &sink).await;
    assert!(!cleared(root) && creates(root) == 1);
    assert_eq!(st.store.items(&t.id, None).unwrap().iter().rev().find(|i| i.kind == "review").unwrap().status.as_deref(), Some("passed"));
}

/// A gh that waits after it has opened the pull request, so that a message can come in there.
fn slow_create(st: &Arc<AppState>, root: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let real = st.settings().gh_path.clone();
    let wrap = root.join("gh-slow");
    fs::write(&wrap, format!("#!/bin/sh\ncase \"$1 $2\" in 'pr create') \"{real}\" \"$@\"; r=$?; touch {0}/creating; sleep 1; exit $r;; esac\nexec \"{real}\" \"$@\"\n", root.display())).unwrap();
    fs::set_permissions(&wrap, fs::Permissions::from_mode(0o755)).unwrap();
    st.settings.write().unwrap().gh_path = wrap.display().to_string();
}

/// The same message, and the worker's next commit passes: Council still knows its own pull request,
/// and brings it up to that commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_from_an_interrupted_opening_is_kept() {
    for by_coordinator in [false, true] {
        let (d, st, sink, t, first) = unpublished(false).await;
        let root = d.path();
        slow_create(&st, root);
        let write = async {
            while !root.join("creating").exists() { tokio::time::sleep(Duration::from_millis(10)).await }
            st.store.add_item(&t.id, "user", "You", "Fix the jump first", None, None, None).unwrap();
        };
        tokio::join!(sweep(&st, &sink), write);
        assert!(st.store.thread(&t.id).unwrap().pr_url.is_none() && creates(root) == 1);
        let second = reviewed_commit(&d, &st, &t);
        fs::write(root.join("head"), &first).unwrap();
        if by_coordinator {
            let _ = as_coordinator(&st, &t, "open_pr", json!({"id":t.id})).await;
        } else {
            sweep(&st, &sink).await;
        }
        let items = st.store.items(&t.id, None).unwrap();
        assert_eq!(st.store.thread(&t.id).unwrap().pr_url.as_deref(), Some(URL), "{items:?}");
        // The stand-in's head doesn't follow the push.
        let origin = st.paths.runtime.join("test-origin.git");
        assert_eq!(git::git(&origin, &["rev-parse", "codex/task"]).unwrap().trim(), second);
        assert!(creates(root) == 1 && !items.iter().any(|i| i.text.contains("that Council didn't open")));
    }
}

/// Newer work replaces a worker whose pull request is open: Council neither updates nor clears it by
/// itself. The coordinator still can.
#[tokio::test]
async fn an_open_pull_request_of_replaced_work_is_left_to_the_coordinator() {
    let (d, st, sink, t, first) = unpublished(false).await;
    let root = d.path();
    sweep(&st, &sink).await;
    st.store.create_thread(&t.project_id, &format!("Work again (replaces T{})", t.number), "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
    let t = st.store.thread(&t.id).unwrap();
    let second = reviewed_commit(&d, &st, &t);
    fs::write(root.join("head"), &first).unwrap();
    for _ in 0..2 { sweep(&st, &sink).await; }
    let origin = st.paths.runtime.join("test-origin.git");
    assert_eq!(git::git(&origin, &["rev-parse", "codex/task"]).unwrap().trim(), first);
    let told = |text: &str| st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains(text)).count();
    assert_eq!(told("doesn't bring"), 1, "{:?}", st.store.items(&t.id, None).unwrap());
    // Somebody pushed it: it still isn't cleared by itself.
    fs::write(root.join("head"), &second).unwrap();
    let _ = fs::remove_file(root.join("labels"));
    git::git(&root.join("worker"), &["push", "-q", origin.to_str().unwrap(), "HEAD:codex/task"]).unwrap();
    st.claude_polls.lock().unwrap().clear();
    clear_sweep::run(&st, &sink).await;
    assert!(publication::clear_reviewed(&st, &sink, &t).await.unwrap().contains("replaces or continues"));
    assert!(!cleared(root));
    as_coordinator(&st, &t, "open_pr", json!({"id":t.id})).await.unwrap();
    assert!(cleared(root), "{:?}", st.store.items(&t.id, None).unwrap());
}

/// GitHub fails while a cleared pull request is confirmed once more. Council takes the label off
/// itself then, which is nobody's hold: the next try puts it back.
#[tokio::test]
async fn a_failed_recheck_is_nobodys_hold() {
    use std::os::unix::fs::PermissionsExt;
    let mut taken_off = 0;
    for n in 1..8 {
        let (d, st, sink, t, _) = unpublished(false).await;
        let root = d.path();
        sweep(&st, &sink).await;
        let real = st.settings().gh_path.clone();
        let wrap = root.join("gh-nth");
        fs::write(&wrap, format!("#!/bin/sh\nif [ \"$1 $2\" = 'pr view' ]; then echo x >> {0}/seen; [ $(wc -l < {0}/seen) = {n} ] && {{ echo 'error connecting to api.github.com' >&2; exit 1; }}; fi\nexec \"{real}\" \"$@\"\n", root.display())).unwrap();
        fs::set_permissions(&wrap, fs::Permissions::from_mode(0o755)).unwrap();
        st.settings.write().unwrap().gh_path = wrap.display().to_string();
        let _ = as_coordinator(&st, &t, "open_pr", json!({"id":t.id})).await;
        taken_off += usize::from(!cleared(root));
        let again = as_coordinator(&st, &t, "open_pr", json!({"id":t.id})).await;
        assert!(cleared(root), "{n}: {again:?}");
    }
    assert!(taken_off > 0, "no case took the label off");
}

/// The pause returns while Council is still looking at GitHub before it opens a pull request.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_during_publishing_opens_and_clears_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let (d, st, sink, t, _) = unpublished(false).await;
    let root = d.path();
    let real = st.settings().gh_path.clone();
    let wrap = root.join("gh-slow");
    fs::write(&wrap, format!("#!/bin/sh\n[ -e {0}/began ] || {{ touch {0}/began; sleep 1; }}\nexec \"{real}\" \"$@\"\n", root.display())).unwrap();
    fs::set_permissions(&wrap, fs::Permissions::from_mode(0o755)).unwrap();
    st.settings.write().unwrap().gh_path = wrap.display().to_string();
    let stop = async {
        while !root.join("began").exists() { tokio::time::sleep(Duration::from_millis(10)).await }
        pause::pause(&st, &sink, &t.project_id, Some("stop")).await.unwrap();
        creates(root)
    };
    let (_, before) = tokio::join!(sweep(&st, &sink), stop);
    assert!(pause::is(&st, &t.project_id));
    assert_eq!((before, creates(root), cleared(root)), (0, 0, false), "pull requests when the pause returned, pull requests after it, cleared to merge");
    // The review still counts, and nothing has to be asked again.
    pause::resume(&st, &sink, &t.project_id).await.unwrap();
    sweep(&st, &sink).await;
    assert_eq!((creates(root), cleared(root)), (1, true), "after the resume");
}


fn unattended(st: &AppState) {
    let mut s = st.settings.write().unwrap();
    s.github_confirm_writes = false;
    s.autonomous_handoffs = true;
}
async fn waiting_fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Thread, String) {
    let (d, st, sink, t, sha) = clearing_fixture();
    strict_robot(d.path(), 0);
    unattended(&st);
    publish(&st, &sink, &t).await.unwrap();
    st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
    assert!(!cleared(d.path()) && autopilot::clear_wait(&st, &t.id, &sha).is_some());
    let t = st.store.thread(&t.id).unwrap();
    (d, st, sink, t, sha)
}
fn log(st: &AppState, t: &Thread) -> Vec<String> {
    st.store.items(&t.id, None).unwrap().into_iter().map(|i| format!("{}: {}", i.kind, i.text)).collect()
}

/// A message that comes in while Council reads the push log. `pushed` 20 is the control without a wait.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_while_the_push_log_is_read_counts() {
    let mut wrong = vec![];
    for pushed in [20, 0] {
        let (d, st, sink, t, sha) = unpublished(false).await;
        let root = d.path();
        strict_robot(root, pushed);
        fs::write(root.join("pause"), "api repos/org/demo/activity").unwrap();
        let write = async {
            while !root.join("waiting").exists() { tokio::time::sleep(Duration::from_millis(10)).await }
            st.store.add_item(&t.id, "user", "You", "Fix the jump first", None, None, None).unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
            fs::write(root.join("release"), "").unwrap();
        };
        tokio::join!(sweep(&st, &sink), write);
        assert!(!cleared(root), "{pushed}: at once");
        st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
        later(root, &st, &sink, &sha, 12).await;
        if cleared(root) { wrong.push(pushed) }
    }
    assert!(wrong.is_empty(), "cleared although the worker was sent a message: {wrong:?}");
}

/// What list_workers says once the wait can't end by itself any more.
#[tokio::test]
async fn list_workers_says_when_a_wait_cannot_end_by_itself() {
    let mut wrong = vec![];
    for case in ["message", "ask first", "archived", "paused", "new commit"] {
        let (d, st, sink, t, sha) = waiting_fixture().await;
        let root = d.path();
        match case {
            "message" => { st.store.add_item(&t.id, "user", "You", "Why this way?", None, None, None).unwrap(); }
            "ask first" => st.settings.write().unwrap().github_confirm_writes = true,
            "archived" => { crate::orchestration::archive::archive(&st.store.conn(), &t.project_id, &[t.id.clone()], "tidy", 1).unwrap(); }
            "paused" => { pause::pause(&st, &sink, &t.project_id, None).await.unwrap(); }
            _ => fs::write(root.join("head"), "b".repeat(40)).unwrap(),
        }
        for _ in 0..3 { later(root, &st, &sink, &sha, 60).await; }
        let facts = publication_facts(&st, &t).await;
        let says = facts["github_now"].as_str().unwrap().contains("needs no new review");
        assert_eq!(cleared(root), case == "archived", "{case}");
        if !cleared(root) && says { wrong.push(case) }
    }
    assert!(wrong.is_empty(), "still says it is cleared by itself in a few minutes: {wrong:?}");
}

#[tokio::test]
async fn a_wait_that_goes_on_ends_in_one_label() {
    for case in ["hold and release", "open_pr again", "fail then pass", "github away", "message then open_pr", "pause and resume", "rewait"] {
        let (d, st, sink, t, sha) = waiting_fixture().await;
        let root = d.path();
        match case {
            "hold and release" => {
                as_coordinator(&st, &t, "hold_pr", json!({"id":t.id,"hold":true,"reason":"x"})).await.unwrap();
                later(root, &st, &sink, &sha, 12).await;
                assert!(!cleared(root));
                as_coordinator(&st, &t, "hold_pr", json!({"id":t.id,"hold":false})).await.unwrap();
            }
            "open_pr again" => {
                as_coordinator(&st, &t, "open_pr", json!({"id":t.id})).await.unwrap();
                assert!(!cleared(root));
            }
            "fail then pass" => {
                verdict(&st, &t, &sha, false);
                publication::withdraw_clearance(&st, &sink, &t, &sha, publication::Withdrawn::FailedReview).await;
                verdict(&st, &t, &sha, true);
                clear_sweep::run(&st, &sink).await;
                assert!(!cleared(root) && autopilot::clear_wait(&st, &t.id, &sha).is_some());
            }
            "github away" => {
                fs::write(root.join("fail-robot"), "").unwrap();
                later(root, &st, &sink, &sha, 12).await;
                assert!(!cleared(root));
                fs::remove_file(root.join("fail-robot")).unwrap();
            }
            "message then open_pr" => {
                st.store.add_item(&t.id, "user", "You", "Why this way?", None, None, None).unwrap();
                later(root, &st, &sink, &sha, 12).await;
                assert!(!cleared(root));
                as_coordinator(&st, &t, "open_pr", json!({"id":t.id})).await.unwrap();
            }
            "pause and resume" => {
                pause::pause(&st, &sink, &t.project_id, None).await.unwrap();
                later(root, &st, &sink, &sha, 12).await;
                assert!(!cleared(root));
                pause::resume(&st, &sink, &t.project_id).await.unwrap();
            }
            _ => {
                // The log shows the push only later than Council assumed.
                st.store.conn().execute("UPDATE autopilot_actions SET detail=json_set(detail,'$.until',1) WHERE action='clear-wait'", []).unwrap();
                clear_sweep::run(&st, &sink).await;
                assert!(!cleared(root), "robot would still refuse");
            }
        }
        if case != "message then open_pr" || !cleared(root) { later(root, &st, &sink, &sha, 12).await; }
        assert!(cleared(root), "{case}: {:#?}", log(&st, &t));
    }
}

/// The user's own click, in a project that is paused.
#[tokio::test]
async fn the_users_own_click_counts_in_a_paused_project() {
    for pushed in [20, 0] {
        let (d, st, sink, t, sha) = clearing_fixture();
        let root = d.path();
        strict_robot(root, pushed);
        unattended(&st);
        pause::pause(&st, &sink, &t.project_id, None).await.unwrap();
        let r = publication::open_pr(&st, &sink, &t.id, "Work", false).await;
        st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
        later(root, &st, &sink, &sha, 12).await;
        assert!(r.is_ok() && cleared(root), "{pushed}: {r:?} {:#?}", log(&st, &t));
    }
}

/// Newer work that replaces this one is started during the wait.
#[tokio::test]
async fn work_replaced_during_the_wait_is_not_cleared() {
    let (d, st, sink, t, sha) = waiting_fixture().await;
    let root = d.path();
    st.store.create_thread(&t.project_id, &format!("Work again (replaces T{})", t.number), "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
    later(root, &st, &sink, &sha, 12).await;
    assert!(!cleared(root) && said(&st, &t, "replaces or continues it"), "{:#?}", log(&st, &t));
    assert!(publication_facts(&st, &t).await["github_now"].as_str().unwrap().contains("replaces or continues it"));
    // Somebody who knows of the newer thread wants this one to merge too.
    as_coordinator(&st, &t, "open_pr", json!({"id":t.id})).await.unwrap();
    later(root, &st, &sink, &sha, 12).await;
    assert!(cleared(root), "{:#?}", log(&st, &t));
}
