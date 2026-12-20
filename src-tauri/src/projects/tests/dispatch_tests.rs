use super::*;
use std::fs;

async fn retarget_at(root: &Path, st: &AppState, project: &str, path_only: bool) {
    tokio::time::timeout(Duration::from_secs(8), async {
        while !root.join("waiting").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("missing fake CLI barrier");
    let mut input = project_input(&st.store.project(project).unwrap());
    if path_only {
        input.repo_path = Some(root.join("another").display().to_string());
    } else {
        input.github_repo = Some("org/other".into());
    }
    st.store.update_project(project, &input).unwrap();
}

#[tokio::test]
async fn running_codex_rechecks_queued_turn_busy_retry_and_detached_check_in() {
    for mode in ["queued", "busy", "drop"] {
        let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        let root = d.path();
        fs::write(root.join("pause"), "exec resume").unwrap();
        let launch = worker::CloudLaunch {
            program: root.join("fake"),
            account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
            cwd: root.to_owned(),
            env: None,
            model: None,
        };
        worker::spawn_cloud(
            st.clone(),
            sink.clone(),
            t.id.clone(),
            t.generation,
            launch,
            Some(mode.into()),
            false,
        )
        .await
        .unwrap();
        if mode == "queued" {
            send(st.clone(), sink.clone(), &t.id, "before", "Coordinator")
                .await
                .unwrap();
        }
        retarget_at(root, &st, &t.project_id, mode == "busy").await;
        assert!(
            send(st.clone(), sink.clone(), &t.id, "after", "Coordinator")
                .await
                .is_err()
        );
        fs::write(root.join("release"), "").unwrap();
        wait_status(&st, &t.id, &["failed"]).await;
        let error = st.store.thread(&t.id).unwrap().error.unwrap();
        assert!(error.contains("reservation"), "{error}");
        assert_eq!(fs::read_to_string(root.join("calls")).unwrap().trim(), mode);
        assert!(!st
            .store
            .items(&t.id, None)
            .unwrap()
            .iter()
            .any(|i| i.text == "after"));
    }
}

#[tokio::test]
async fn claude_rechecks_destination_after_auth_probe() {
    let (d, st, sink, p) = web_fixture();
    let mut req = new(&p, &st, BackendKind::Claude, "task");
    req.cloud = true;
    fs::write(d.path().join("pause"), "auth status").unwrap();
    let change = async {
        retarget_at(d.path(), &st, &p.id, false).await;
        fs::write(d.path().join("release"), "").unwrap();
    };
    let (result, ()) = tokio::join!(start_thread(st.clone(), sink, req), change);
    assert!(result.is_err());
    assert!(!d.path().join("launches").exists());
}

#[tokio::test]
async fn retarget_stops_issue_claim_and_release_at_each_write() {
    for phase in ["before", "label list", "label create", "issue edit"] {
        let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        st.store.set_thread_issue(&t.id, 42).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        let root = d.path();
        fs::write(root.join("race"), "").unwrap();
        fs::write(root.join("pause"), phase).unwrap();
        if phase == "before" {
            fs::write(root.join("waiting"), "").unwrap();
            retarget_at(root, &st, &t.project_id, false).await;
            assert!(release_issue(&st, &sink, &t.id, "done").await.is_err());
        } else {
            let action = async {
                if phase == "issue edit" {
                    release_issue(&st, &sink, &t.id, "done").await
                } else {
                    crate::github::claim(
                        &st,
                        "org/demo",
                        42,
                        &t.backend,
                        t.branch.as_deref().unwrap(),
                        "task",
                        || st.store.check_worker_target(&t, Some("org/demo")),
                    )
                    .await
                }
            };
            let change = async {
                retarget_at(root, &st, &t.project_id, phase == "label create").await;
                fs::write(root.join("release"), "").unwrap();
            };
            let (result, ()) = tokio::join!(action, change);
            let error = result.unwrap_err();
            assert!(error.to_string().contains("reservation"), "{phase}: {error:#}");
        }
        let writes = fs::read_to_string(root.join("writes")).unwrap_or_default();
        assert_eq!(
            writes.trim(),
            match phase {
                "issue edit" => "issue edit org/demo",
                "label create" => "label create org/demo",
                _ => "",
            }
        );
    }
}

#[tokio::test]
async fn held_cloud_queue_reopens_and_wakes_once_per_provider() {
    for (kind, legacy) in [
        (BackendKind::Claude, false),
        (BackendKind::Codex, false),
        (BackendKind::Codex, true),
    ] {
        let (d, initial, sink, p) = web_fixture();
        let mut config = project_input(&p);
        config.worker_tools.codex_cloud_env = "frozen".into();
        let project = initial.store.update_project(&p.id, &config).unwrap();
        let cap = |st: &AppState, limit: u64| {
            crate::orchestration::ipc::set_state(
                st,
                json!({
                    "scope":"project","project_id":p.id,"provider":kind.as_str(),
                    "policy":{"max_parallel":limit}
                }),
            )
            .unwrap();
        };
        cap(&initial, 0);
        let held = |title| {
            let mut req = new(&project, &initial, kind, title);
            req.cloud = true;
            start_thread(initial.clone(), sink.clone(), req)
        };
        // Failure halfway through staging must roll back the branch as well.
        initial
            .store
            .conn()
            .execute_batch(
                "CREATE TRIGGER reject_message BEFORE INSERT ON thread_items
            WHEN NEW.kind='user' BEGIN SELECT RAISE(ABORT,'fixture'); END;",
            )
            .unwrap();
        assert!(held("rollback").await.is_err());
        initial
            .store
            .conn()
            .execute_batch("DROP TRIGGER reject_message")
            .unwrap();
        assert!(initial.store.threads(Some(&p.id)).unwrap().is_empty());
        let dependency = initial
            .store
            .create_thread(
                &p.id,
                "Prerequisite",
                "prepare",
                "claude",
                "a",
                None,
                "read_only",
                "user",
            )
            .unwrap();
        initial.store.set_thread_status(&dependency.id, "idle", None).unwrap();
        let mut req = new(&project, &initial, kind, "held");
        req.cloud = true;
        let t = start_configured(
            initial.clone(),
            sink.clone(),
            req,
            json!({"task":{"dependencies":[dependency.id]}}),
        )
        .await
        .unwrap();
        assert_eq!(t.status, "queued");
        assert!(t.started_at.is_none() && t.session_id.is_none());
        let cancel = held("cancel").await.unwrap();
        remove_thread(&initial, &cancel.id, false, false).await.unwrap();
        assert!(initial.store.thread(&cancel.id).is_err());
        assert!(!d.path().join("launches").exists());
        let db = d.path().join("queue.sqlite");
        initial.store.snapshot_to(&db).unwrap();
        if legacy {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute("UPDATE threads SET cloud_phase='',started_at=1 WHERE id=?", [&t.id])
                .unwrap();
            c.pragma_update(None, "user_version", 22i64).unwrap();
        }
        let mut settings = initial.settings();
        settings.codex_path = settings.claude_path.clone();
        let reopen = || {
            let mut st = AppState::new(Paths::under(d.path()), Store::open(&db).unwrap(), settings.clone());
            st.selftest = Some("offline-cloud-queue".into());
            Arc::new(st)
        };
        let st = reopen();
        st.store.mark_threads_interrupted().unwrap();
        coordinator::start_queued(&st, &sink).await;
        assert_eq!(st.store.thread(&t.id).unwrap().status, "queued");
        assert!(resume(st.clone(), sink.clone(), &t.id, None).await.is_err());
        assert!(!d.path().join("launches").exists());
        let peer = reopen();
        cap(&st, 1);
        coordinator::start_queued(&st, &sink).await;
        assert_eq!(
            st.store.thread(&t.id).unwrap().status,
            "queued",
            "dependency still incomplete"
        );
        st.store
            .mark_worker_done(&dependency.id, dependency.generation)
            .unwrap();
        let busy = st
            .store
            .create_thread(&p.id, "Busy", "occupied", "claude", "a", None, "read_only", "user")
            .unwrap();
        coordinator::start_queued(&st, &sink).await;
        assert_eq!(st.store.thread(&t.id).unwrap().status, "queued");
        st.store.mark_worker_done(&busy.id, busy.generation).unwrap();
        let released = StatusChange {
            thread_id: busy.id,
            old: "starting".into(),
            new: "done".into(),
        };
        tokio::join!(
            coordinator::on_status(&st, &sink, &released),
            coordinator::start_queued(&peer, &sink)
        );
        let expected = if kind == BackendKind::Claude {
            "cloud_pending"
        } else {
            "idle"
        };
        wait_status(&st, &t.id, &[expected, "failed"]).await;
        let started = st.store.thread(&t.id).unwrap();
        assert_eq!(started.status, expected, "{:?}", started.error);
        st.store.require_cloud_session(&started).unwrap();
        assert!(peer.store.claim_cloud_queue(&t.id).unwrap().is_none());
        let launches = || fs::read_to_string(d.path().join("launches")).unwrap();
        assert_eq!(launches().lines().count(), 1);
        assert_eq!(started.session_id.as_deref(), Some(launches().trim()));
        if kind == BackendKind::Codex {
            stop_and_wait(&st, &t.id).await;
        }
        let again = reopen();
        coordinator::start_queued(&again, &sink).await;
        resume(again.clone(), sink.clone(), &t.id, Some("more".into()))
            .await
            .unwrap();
        if kind == BackendKind::Codex {
            wait_status(&again, &t.id, &["idle"]).await;
            assert_eq!(fs::read_to_string(d.path().join("calls")).unwrap().trim(), "more");
            stop_and_wait(&again, &t.id).await;
        }
        assert_eq!(again.store.thread(&t.id).unwrap().session_id, started.session_id);
        assert_eq!(launches().lines().count(), 1);
    }
}

#[tokio::test]
async fn claude_cloud_destination_pin_keeps_managed_defaults() {
    for by_account in [false, true] {
        let (d, st, sink, p) = web_fixture();
        let grant = crate::mcp::Grant {
            owner: crate::mcp::Owner::Coordinator,
            project_id: p.id.clone(),
            thread_id: "fixture".into(),
        };
        let mut args = json!({"title":"web","task":"probe","pinned":true,"cloud":true});
        let expected = if by_account {
            let folder = d.path().join("other");
            fs::create_dir(&folder).unwrap();
            let a = st
                .store
                .add_account(BackendKind::Claude, "Other", Some(&folder))
                .unwrap();
            fs::write(d.path().join("expected-folder"), folder.to_str().unwrap()).unwrap();
            args["account"] = json!(a.id);
            json!({"account_id":a.id,"pinned":true})
        } else {
            args["provider"] = json!("claude");
            json!({"provider":"claude","pinned":true})
        };
        let reply = crate::mcp::tools::call(&st, &grant, "spawn_worker", &args)
            .await
            .unwrap();
        let row: serde_json::Value = serde_json::from_str(&reply).unwrap();
        let t = st.store.thread(row["id"].as_str().unwrap()).unwrap();
        assert_eq!(t.backend, "claude");
        assert_eq!(t.status, "cloud_pending");
        assert!(t.model.is_none());
        if by_account {
            assert_eq!(t.account_id.as_deref(), args["account"].as_str());
        }
        let input = json!({"scope":"agent","thread_id":t.id});
        let view = crate::orchestration::ipc::get_state(&st, input).unwrap();
        assert_eq!(view["policy"], expected);
        let preview = crate::orchestration::ipc::preview_state(
            &st,
            json!({
                "scope":"project","project_id":p.id,"provider":"claude",
                "account_id":t.account_id,"cloud":true,"policy":expected
            }),
        )
        .unwrap();
        assert_eq!(preview["status"], "unverified", "{preview}");
        assert!(preview["model"].is_null() && preview["effort"].is_null());
        st.store.require_cloud_session(&t).unwrap();
        send(st.clone(), sink, &t.id, "follow-up", "Coordinator")
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(d.path().join("launches"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn claude_cloud_destination_pin_cannot_override_restrictions() {
    let (d, st, _, p) = web_fixture();
    let grant = crate::mcp::Grant {
        owner: crate::mcp::Owner::Coordinator,
        project_id: p.id.clone(),
        thread_id: "fixture".into(),
    };
    let args = json!({"title":"web","task":"probe","provider":"claude","pinned":true,"cloud":true});
    for (key, value) in [
        ("model", "fixture"),
        ("effort", "high"),
        ("speed", "standard"),
    ] {
        let mut explicit = args.clone();
        explicit[key] = json!(value);
        assert!(
            crate::mcp::tools::call(&st, &grant, "spawn_worker", &explicit)
                .await
                .is_err(),
            "{explicit}"
        );
    }
    for policy in [
        json!({"model":"fixture","pinned":true}),
        json!({"effort":"high","pinned":true}),
        json!({"speed":"standard","pinned":true}),
        json!({"role_defaults":{"worker":{"effort":"high"}}}),
        json!({"allowed":["fixture"]}),
        json!({"denied":["fixture"]}),
        json!({"provider":"codex","pinned":true}),
        json!({"account_id":"different-account","pinned":true}),
    ] {
        crate::orchestration::ipc::set_state(
            &st,
            json!({"scope":"project","project_id":p.id,"policy":policy}),
        )
        .unwrap();
        assert!(
            crate::mcp::tools::call(&st, &grant, "spawn_worker", &args)
                .await
                .is_err(),
            "{policy}"
        );
    }
    assert!(st.store.threads(Some(&p.id)).unwrap().is_empty());
    assert!(!d.path().join("launches").exists());
}
