//! `read_worker` explains a queued worker from the host's own tables. Each
//! explanation is compared with what the real admission does on the same rows.
use super::*;

async fn read(st: &Arc<AppState>, project: &str, id: &str) -> Result<Value> {
    let token = st.grants.issue(Grant {
        owner: Owner::Coordinator,
        project_id: project.into(),
        thread_id: "caller".into(),
    });
    let line = json!({"token":token,"msg":{"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"read_worker","arguments":{"id":id}}}});
    let response = crate::mcp::handle_line(st, &line.to_string()).await;
    let result = &response["result"];
    let text = result["content"][0]["text"].as_str().context("No text")?;
    ensure!(result["isError"] == false, "{text}");
    Ok(serde_json::from_str(text)?)
}

async fn held(st: &Arc<AppState>, t: &Thread) -> Value {
    let before = st.store.change_count();
    let row = read(st, &t.project_id, &t.id).await.unwrap();
    assert_eq!(st.store.change_count(), before, "read only");
    row["prerequisites"].clone()
}

fn assert_empty(seen: &Value) {
    assert_eq!(seen["blockers"], json!([]), "{seen}");
    assert_eq!(seen["truncated"], false);
    let note = seen["note"].as_str().unwrap();
    assert!(note.contains("does not mean this worker is unblocked"));
}

fn claimed(st: &AppState, t: &Thread) -> bool {
    matches!(admission::claim(st, t), Ok(true))
}

#[tokio::test]
async fn read_worker_explains_real_receipts_and_agrees_with_admission() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    repository(&st, root.path(), &projects[0]);
    let first = worker_row(&st, &projects[0], &account);
    let parent = dependent(&st, &first).await;
    let child = dependent(&st, &st.store.thread(&parent).unwrap()).await;
    let child = st.store.thread(&child).unwrap();

    // `first` never entered the queue, so it is not listed, yet it holds
    // the parent. An empty list must not read as unblocked.
    let queued = st.store.thread(&parent).unwrap();
    assert_empty(&held(&st, &queued).await);
    assert!(!claimed(&st, &queued));
    let seen = held(&st, &child).await;
    assert_eq!(
        seen["blockers"],
        json!([{"id":parent,"path":[parent],"reason":format!("{parent} has not started")}])
    );
    assert!(read(&st, &projects[1], &child.id).await.is_err());

    // Finish the parent through the real claim, proof and receipt.
    st.store.mark_worker_done(&first.id, 0).unwrap();
    assert!(claimed(&st, &queued));
    st.store
        .begin_prepared_run(&parent, &account.id, 0, None, true)
        .unwrap();
    let seen = held(&st, &child).await;
    assert_eq!(
        seen["blockers"][0]["reason"],
        format!("{parent} has not finished")
    );
    let t = st.store.thread(&parent).unwrap();
    commit_fixture(Path::new(t.worktree_path.as_deref().unwrap()));
    let proof = completion::verify(&st, &t).await.unwrap();
    assert!(st.store.finish_worker(&parent, 1, Some(&proof)).unwrap());
    assert_empty(&held(&st, &child).await);
    let done = read(&st, &projects[0], &parent).await.unwrap();
    assert!(done.get("prerequisites").is_none(), "finished work");

    // ?1 is the parent, ?2 the other project. The first case changes nothing,
    // which shows that admission refuses the others because of the edit.
    let cases = [
        ("UPDATE threads SET status=status WHERE id=?1 AND ?2<>''", None),
        (
            "UPDATE threads SET status='idle' WHERE id=?1 AND ?2<>''",
            Some("its worker is no longer done"),
        ),
        (
            "UPDATE threads SET generation=generation+1 WHERE id=?1 AND ?2<>''",
            Some("is for a different attempt"),
        ),
        (
            "DELETE FROM optimization_result WHERE id=?1 AND ?2<>''",
            Some("it has no verified result"),
        ),
        (
            "UPDATE optimization_result SET project=?2 WHERE id=?1",
            Some("is for a different attempt"),
        ),
        (
            "UPDATE optimization_result SET owner=?2 WHERE id=?1",
            Some("is for a different attempt"),
        ),
        (
            "UPDATE optimization_result SET generation=generation+1 WHERE id=?1 AND ?2<>''",
            Some("is for a different attempt"),
        ),
        (
            "UPDATE optimization_result SET attempt=attempt+1 WHERE id=?1 AND ?2<>''",
            Some("is for a different attempt"),
        ),
        (
            "UPDATE optimization_result SET revision=?2 WHERE id=?1",
            Some("is for a different attempt"),
        ),
        (
            "UPDATE orchestration_tasks SET body=json_set(body,'$.priority',13) WHERE id=?1 AND ?2<>''",
            Some("was queued for input"),
        ),
        (
            "UPDATE orchestration_tasks SET body='{' WHERE id=?1 AND ?2<>''",
            Some("its completion could not be checked"),
        ),
        (
            "DELETE FROM threads WHERE id=?1 AND ?2<>''",
            Some("its completion could not be checked"),
        ),
        (
            "UPDATE threads SET project_id=?2,number=999 WHERE id=?1",
            Some("its completion could not be checked"),
        ),
        (
            "UPDATE optimization_work_queue SET project=?2,
                definition=json_set(definition,'$.project',?2) WHERE id=?1",
            Some("is missing from this project's queue"),
        ),
    ];
    for (i, (sql, reason)) in cases.into_iter().enumerate() {
        let path = root.path().join(format!("case-{i}.sqlite"));
        st.store.snapshot_to(&path).unwrap();
        let case = Arc::new(AppState::new(
            st.paths.clone(),
            Store::open(&path).unwrap(),
            st.settings(),
        ));
        let n = case
            .store
            .conn()
            .execute(sql, params![parent, projects[1]])
            .unwrap();
        assert_eq!(n, 1, "{sql}");
        let seen = held(&case, &child).await;
        if let Some(reason) = reason {
            let blockers = seen["blockers"].as_array().unwrap();
            assert_eq!(blockers.len(), 1, "{sql}: {seen}");
            assert_eq!(blockers[0]["path"], json!([parent]));
            let text = blockers[0]["reason"].as_str().unwrap();
            assert!(text.contains(reason), "{sql}: {text}");
        } else {
            assert_empty(&seen);
        }
        assert_eq!(claimed(&case, &child), reason.is_none(), "{sql}");
    }

    // Without the queue there is nothing to list, and it must say so.
    st.store
        .conn()
        .execute_batch("DROP TABLE optimization_work_queue")
        .unwrap();
    let seen = held(&st, &child).await;
    assert!(seen["unknown"].is_string() && seen.get("blockers").is_none());
}
