//! Offline only: an in-memory or temporary database, saved monitor rows as
//! fake provider events, and the stand-in Codex CLI, which must never run.
use super::super::tests::{claim, fixture};
use super::super::{expire, notify};
use super::*;
use crate::projects::worker::{self, CloudStart, Registration};
use crate::state::AppState;
use crate::store::{now_ms, Item, Store, Thread};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

const TURN: &str = "5f0c1d1e-7f8f-4b0a-9a53-0d6f1f1f6a11";

/// A follow-up that Codex started before Council closed: the saved monitor
/// holds its receipt, exactly as the exec stream reader left it.
fn in_flight(st: &AppState, id: &str) -> Item {
    let t = st.store.thread(id).unwrap();
    let row = st.store.enqueue_codex_followup(&t, "User", "Run the\n tests again").unwrap();
    st.store.cloud_transition(id, t.generation, &row.id, "cloud_queued", "cloud_sending").unwrap();
    st.store.conn().execute(
        "UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.receipt_turn',?2,'$.receipt_item',?3,
            '$.passive',json('false'),'$.disconnected',json('false')) WHERE id=?1",
        params![id, TURN, row.id]).unwrap();
    row
}

fn receipts(st: &AppState, id: &str) -> Vec<Item> {
    st.store.items(id, None).unwrap().into_iter()
        .filter(|i| i.kind == "system" && i.data.as_ref().is_some_and(|d| d.get(KEY).is_some())).collect()
}

fn notes(st: &AppState, ids: &[String]) -> Vec<Item> {
    ids.iter().flat_map(|id| st.store.items(id, None).unwrap()).filter(|i| i.kind == "note").collect()
}

fn status(st: &AppState, item: &Item) -> Option<String> {
    st.store.item(&item.id).unwrap().status
}

#[tokio::test]
async fn receipt_survives_repeated_restarts_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("receipt.sqlite");
    let at = now_ms() - 60_000;
    let (initial, ids) = fixture(1, at);
    let id = &ids[0];
    let row = in_flight(&initial, id);
    let later = initial.store.enqueue_codex_followup(&initial.store.thread(id).unwrap(), "User", "Then deploy").unwrap();
    initial.store.snapshot_to(&path).unwrap();
    drop(initial);
    let restart = || {
        let store = Store::open(&path).unwrap();
        store.mark_threads_interrupted().unwrap();
        let settings = crate::settings::Settings { resume_after_restart: true, ..Default::default() };
        Arc::new(AppState::new(crate::paths::Paths::under(dir.path()), store, settings))
    };

    // First start: kept before any claim, then a crash before the claim.
    let st = restart();
    let (report, results) = mpsc::unbounded_channel::<Thread>();
    let summary = notify(st.clone(), st.sink(), results);
    let kept = receipts(&st, id);
    assert_eq!(kept.len(), 1, "kept in the caller, not when the summary runs");
    let saved = &kept[0].data.as_ref().unwrap()[KEY];
    assert_eq!(saved, &json!({"turn":TURN,"item":row.id,"started":true,"observed":at,
        "generation":7,"session":"task-0","account":"a","env":null}));
    assert!(kept[0].text.contains("Codex had started for this message: \"Run the tests again\""));
    assert!(kept[0].text.contains("will not send the message again"));
    assert_eq!(status(&st, &row).as_deref(), Some("cloud_uncertain"));
    drop((report, summary, st));

    // Second start: the same receipt is still saved and is not written twice.
    // The claim then erases it from the monitor, but not from the timeline.
    let st = restart();
    let (report, results) = mpsc::unbounded_channel::<Thread>();
    let summary = notify(st.clone(), st.sink(), results);
    assert_eq!(receipts(&st, id), kept);
    let pin = claim(&st, id, at);
    let restored = pin.cloud_monitor.as_ref().unwrap();
    assert!(restored.receipt_turn.is_none() && restored.receipt_item.is_none());
    // A restored observer is not a connection.
    assert_eq!(pin.cloud_status.as_ref().unwrap().connectivity, "unknown");
    assert_eq!(pin.cloud_status.as_ref().unwrap().recovery, "pending");
    assert_eq!(receipts(&st, id), kept);
    drop((report, summary, st));

    // Third start: the deadline is not extended and the monitor is retired.
    let st = restart();
    let (report, results) = mpsc::unbounded_channel();
    let summary = notify(st.clone(), st.sink(), results);
    let pin = claim(&st, id, at + 20_000);
    assert_eq!(pin.cloud_monitor.as_ref().unwrap().deadline(), Some(at + 30_000));
    let stopped = st.store.expire_codex_recovery(&pin, at + 30_000).unwrap().unwrap().0;
    report.send(stopped).unwrap();
    drop(report);
    summary.await;
    assert_eq!(receipts(&st, id), kept);
    assert_eq!(notes(&st, &ids).len(), 1);
    drop(st);

    // Later starts change nothing: one receipt, one note, the same held rows.
    for _ in 0..2 {
        let st = restart();
        let (report, results) = mpsc::unbounded_channel::<Thread>();
        drop(report);
        notify(st.clone(), st.sink(), results).await;
        let current = st.store.thread(id).unwrap();
        assert_eq!((current.status.as_str(), current.generation), ("stopped", 9));
        assert_eq!(current.cloud_status.as_ref().unwrap().recovery, "timed_out");
        assert_eq!(current.cloud_status.as_ref().unwrap().connectivity, "unknown");
        assert!(current.codex_recovery_held());
        assert_eq!(receipts(&st, id), kept);
        assert_eq!(notes(&st, &ids).len(), 1);
        assert_eq!(st.store.cloud_head(id).unwrap().unwrap().id, row.id);
        assert_eq!(status(&st, &row).as_deref(), Some("cloud_uncertain"));
        assert_eq!(status(&st, &later).as_deref(), Some("cloud_pending"));
    }
}

#[tokio::test]
async fn unavailable_provider_keeps_the_receipt_and_never_runs_the_cli() {
    for installed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        // The stand-in CLI appends every invocation to `calls` in its folder.
        let program = dir.path().join("codex");
        if installed {
            let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes/fake_codex_cloud.sh");
            std::fs::copy(fake, &program).unwrap();
        }
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(1, at);
        let id = &ids[0];
        let row = in_flight(&st, id);
        st.store.mark_threads_interrupted().unwrap();
        let (first, results) = mpsc::unbounded_channel::<Thread>();
        let crashed = notify(st.clone(), st.sink(), results);
        // The first start claimed the worker and then died, so its deadline
        // has passed by the time the second start restores the monitor.
        claim(&st, id, at);
        drop((first, crashed));
        st.store.mark_threads_interrupted().unwrap();

        let (report, results) = mpsc::unbounded_channel();
        let summary = notify(st.clone(), st.sink(), results);
        let target = st.store.thread(id).unwrap();
        let launch = worker::CloudLaunch {
            program: program.clone(), cwd: dir.path().to_owned(),
            account: crate::backends::Account { id: "a".into(), name: "Synthetic".into(),
                kind: crate::backends::BackendKind::Codex, folder: None },
            env: None, model: None,
        };
        worker::spawn_bound_cloud(st.clone(), st.sink(), &target, launch, None, CloudStart::Recovery(report)).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), summary).await.unwrap();

        let stopped = st.store.thread(id).unwrap();
        assert_eq!(stopped.status, "stopped");
        assert!(stopped.error.as_ref().unwrap().contains("Remote Codex state unknown"));
        assert_eq!(stopped.cloud_status.as_ref().unwrap().provider_status, "unknown");
        assert_eq!(stopped.cloud_status.as_ref().unwrap().passive_reconciliation, "unsupported");
        assert!(stopped.codex_recovery_held());
        assert!(st.workers.lock().await.is_empty(), "no dead monitor left registered");
        assert!(!dir.path().join("calls").exists(), "recovery ran the CLI");
        assert_eq!(receipts(&st, id).len(), 1);
        assert_eq!(notes(&st, &ids).len(), 1);
        assert_eq!(status(&st, &row).as_deref(), Some("cloud_uncertain"));
        assert!(st.pending_notes.lock().unwrap().is_empty());
        assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
    }
}

#[test]
fn wrong_identity_is_never_evidence() {
    let hold = json!({"deadline_ms":1,"timed_out":true,"manual":false,"generation":7,
        "session":"task-0","account":"a","env":null}).to_string();
    let long = "a".repeat(65);
    let cases: Vec<(&str, String)> = vec![
        ("control", "SELECT 1".into()),
        ("row for another task", "UPDATE thread_items SET data=json_set(data,'$.session','task-9') WHERE kind='user'".into()),
        ("row for another account", "UPDATE thread_items SET data=json_set(data,'$.account','b') WHERE kind='user'".into()),
        ("row for another environment", "UPDATE thread_items SET data=json_set(data,'$.env','other') WHERE kind='user'".into()),
        ("row without an identity", "UPDATE thread_items SET data=NULL WHERE kind='user'".into()),
        ("receipt for a missing row", "UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.receipt_item','missing')".into()),
        ("receipt for a later row", "UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.receipt_item',
            (SELECT id FROM thread_items WHERE kind='user' ORDER BY rowid DESC LIMIT 1))".into()),
        ("row already acknowledged", "UPDATE thread_items SET status='cloud_acknowledged' WHERE status='cloud_uncertain'".into()),
        ("row never sent", "UPDATE thread_items SET status='cloud_pending' WHERE status='cloud_uncertain'".into()),
        ("passive observer", "UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.passive',json('true'))".into()),
        ("recorded outcome", "UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.state','completed')".into()),
        ("task changed", "UPDATE threads SET session_id='task-9'".into()),
        ("account changed", "UPDATE threads SET account_id='b'".into()),
        ("environment changed", "UPDATE threads SET cloud_env='other'".into()),
        ("stopped by the user", "UPDATE threads SET error=NULL".into()),
        ("hold already timed out", format!("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.recovery',json('{hold}'))")),
        ("Claude worker", "UPDATE threads SET backend='claude',cloud_env='fixture'".into()),
        ("history-only review", "UPDATE threads SET profile='read_only'".into()),
        ("malformed turn", "UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.receipt_turn','turn 1\nnote')".into()),
        ("oversized turn", format!("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.receipt_turn','{long}')")),
        ("no receipt", "UPDATE threads SET cloud_monitor=json_remove(cloud_monitor,'$.receipt_turn')".into()),
        ("unreadable monitor", "UPDATE threads SET cloud_monitor='{'".into()),
        ("conflicting task in the saved stream", "INSERT INTO events(owner_kind,owner_id,seq,ts,raw)
            SELECT 'thread',id,1,1,'{\"type\":\"thread.started\",\"thread_id\":\"task-9\"}' FROM threads".into()),
    ];
    for (case, change) in cases {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(1, at);
        let id = &ids[0];
        let row = in_flight(&st, id);
        st.store.enqueue_codex_followup(&st.store.thread(id).unwrap(), "User", "Then deploy").unwrap();
        st.store.mark_threads_interrupted().unwrap();
        st.store.conn().execute_batch(&change).unwrap_or_else(|e| panic!("{case}: {e}"));
        let kept = preserve(&st.store);
        assert_eq!(kept.len(), usize::from(case == "control"), "{case}");
        assert_eq!(receipts(&st, id), kept, "{case}");
        // Nothing else changes either way.
        let after: Vec<_> = st.store.items(id, None).unwrap().into_iter().filter(|i| i.kind == "user").collect();
        assert_eq!(after.len(), 2, "{case}");
        assert_eq!(after[0].id, row.id, "{case}");
        assert!(st.workers.try_lock().unwrap().is_empty());
    }
}

#[test]
fn a_snapshot_that_lost_the_race_writes_nothing() {
    let at = now_ms() - 60_000;
    // 0: the restart claim won. 1: the user acknowledged the message. 2: unchanged.
    for won in 0..3 {
        let (st, ids) = fixture(1, at);
        let id = &ids[0];
        let row = in_flight(&st, id);
        st.store.mark_threads_interrupted().unwrap();
        let t = st.store.thread(id).unwrap();
        let receipt = read(&t, st.store.cloud_head(id).unwrap().as_ref()).unwrap();
        match won {
            0 => { claim(&st, id, at); }
            1 => { st.store.cloud_transition(id, t.generation, &row.id, "cloud_uncertain", "cloud_acknowledged").unwrap(); }
            _ => {}
        }
        assert_eq!(record(&st.store, &t, &receipt).unwrap().is_some(), won == 2);
        assert!(record(&st.store, &t, &receipt).unwrap().is_none(), "never twice");
        assert_eq!(receipts(&st, id).len(), usize::from(won == 2));
    }
}

#[test]
fn first_turn_and_receipt_only_are_told_apart() {
    let at = now_ms() - 60_000;
    // (has a row, the saved stream had started the turn)
    for (queued, started) in [(true, true), (true, false), (false, true), (false, false)] {
        let (st, ids) = fixture(1, at);
        let id = &ids[0];
        if queued {
            in_flight(&st, id);
        } else {
            st.store.conn().execute("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,
                '$.receipt_turn',?2,'$.passive',json('false'),'$.disconnected',json('false')) WHERE id=?1",
                params![id, TURN]).unwrap();
        }
        if !started {
            // A receipt alone leaves the stream unbound: a busy rejection can still follow.
            st.store.conn().execute("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.state','connecting',
                '$.disconnected',json('true'),'$.stream_generation',NULL) WHERE id=?1", [id]).unwrap();
        }
        st.store.mark_threads_interrupted().unwrap();
        let kept = preserve(&st.store);
        assert_eq!(kept.len(), 1);
        let saved = &kept[0].data.as_ref().unwrap()[KEY];
        assert_eq!(saved["started"], json!(started));
        assert_eq!(saved["item"].is_string(), queued);
        let text = &kept[0].text;
        assert_eq!(text.contains("had started"), started, "{text}");
        assert_eq!(text.contains("rejected it as busy was not observed"), queued && !started, "{text}");
        assert_eq!(text.contains("first turn"), !queued, "{text}");
        assert_eq!(text.contains("acknowledge the message without resending"), queued, "{text}");
        assert!(text.contains("did not contact Codex"), "{text}");
    }
}

#[tokio::test]
async fn duplicate_reports_and_restarts_deliver_nothing_twice() {
    let at = now_ms() - 60_000;
    let (st, ids) = fixture(1, at);
    let id = &ids[0];
    let row = in_flight(&st, id);
    let later = st.store.enqueue_codex_followup(&st.store.thread(id).unwrap(), "User", "Then deploy").unwrap();
    st.store.mark_threads_interrupted().unwrap();
    let (report, results) = mpsc::unbounded_channel();
    let summary = notify(st.clone(), st.sink(), results);
    assert!(preserve(&st.store).is_empty(), "already kept");
    let pin = claim(&st, id, at);
    assert!(preserve(&st.store).is_empty(), "the claim erased the saved receipt");
    let (tx, mut rx) = mpsc::unbounded_channel();
    st.workers.lock().await.insert(id.clone(), Registration::fixture(pin.generation, tx));
    let stopped = expire(&st, &st.sink(), &pin, at + 30_000).await.unwrap().unwrap();
    assert!(expire(&st, &st.sink(), &pin, at + 30_001).await.unwrap().is_none());
    // The same outcome reported twice is still one note.
    report.send(stopped.clone()).unwrap();
    report.send(stopped.clone()).unwrap();
    drop(report);
    summary.await;
    assert_eq!(notes(&st, &ids).len(), 1);
    assert_eq!(receipts(&st, id).len(), 1);
    assert!(rx.try_recv().is_err(), "no wake, prompt or Stop reached the monitor");
    assert!(st.workers.lock().await.is_empty());
    assert!(st.pending_notes.lock().unwrap().is_empty());
    // The acknowledged message stays at the head, so nothing queued behind
    // it can be sent first, and it is never put back in the queue itself.
    assert_eq!(st.store.cloud_head(id).unwrap().unwrap().id, row.id);
    assert_eq!(status(&st, &row).as_deref(), Some("cloud_uncertain"));
    assert_eq!(status(&st, &later).as_deref(), Some("cloud_pending"));
    let sent: Vec<_> = st.store.items(id, None).unwrap().into_iter().filter(|i| i.kind == "user").collect();
    assert_eq!(sent.len(), 2);

    // The user resolves it by hand. Further starts add nothing.
    st.store.cloud_transition(id, stopped.generation, &row.id, "cloud_uncertain", "cloud_acknowledged").unwrap();
    for _ in 0..2 {
        assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
        let (report, results) = mpsc::unbounded_channel::<Thread>();
        drop(report);
        notify(st.clone(), st.sink(), results).await;
        assert_eq!(receipts(&st, id).len(), 1);
        assert_eq!(notes(&st, &ids).len(), 1);
        assert_eq!(status(&st, &later).as_deref(), Some("cloud_pending"));
    }
}
