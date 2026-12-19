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
