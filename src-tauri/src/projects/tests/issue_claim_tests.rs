//! An issue is claimed while a worker is on it: not while that worker waits, nor after it is gone.
use super::*;
use std::fs;

const N: i64 = 42;

/// One local slot, and issue 42 on (fake) GitHub.
fn fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Project) {
    let (d, st, sink, p) = web_fixture();
    {
        let mut s = st.settings.write().unwrap();
        s.claude_path = fake("fake_claude_worker.sh");
        s.max_workers = 1;
        s.notifications = false;
    }
    git::git(&d.path().join("repo"), &["remote", "add", "origin", "https://github.com/org/demo.git"]).unwrap();
    fs::write(d.path().join("race"), "stable").unwrap();
    on_github(d.path(), &[]);
    (d, st, sink, p)
}

/// What GitHub shows for the issue: these comments, and the labels of the claim that stands.
fn on_github(root: &Path, comments: &[String]) {
    let claim = comments.last().filter(|c| c.starts_with("CLAIM "));
    let labels: Vec<_> = claim.iter().flat_map(|c| ["claimed", if c.contains("lane:codex") { "lane: codex" } else { "lane: claude" }]).map(|l| json!({"name": l})).collect();
    let comments: Vec<_> = comments.iter().map(|b| json!({"author": {"login": "me"}, "body": b, "createdAt": ""})).collect();
    let issue = json!({"number": N, "title": "Rain", "state": "OPEN", "url": "", "assignees": [], "body": "", "comments": comments, "labels": labels});
    fs::write(root.join("issues.json"), json!([issue]).to_string()).unwrap();
}

/// The CLAIM and RELEASE comments Council wrote.
fn comments(root: &Path) -> Vec<String> {
    fs::read_to_string(root.join("bodies")).unwrap_or_default().lines().map(String::from).collect()
}

async fn soon(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never: {what}");
}

fn request(st: &AppState, p: &Project, title: &str) -> NewThread {
    let mut req = new(p, st, BackendKind::Claude, title);
    req.issue = Some(N);
    req
}

fn noted(st: &AppState, id: &str, what: &str) -> usize {
    st.store.items(id, None).unwrap().iter().filter(|i| i.text.starts_with(what)).count()
}

async fn sweep(st: &Arc<AppState>, sink: &Sink) {
    st.claude_polls.lock().unwrap().clear();
    issue_claim::run(st, sink).await;
}

#[tokio::test]
async fn an_issue_is_claimed_when_its_worker_starts_and_not_before() {
    let (d, st, sink, p) = fixture();
    let busy = st.store.create_thread(&p.id, "Busy", "occupied", "claude", "a", None, "read_only", "user").unwrap();
    let t = start_thread(st.clone(), sink.clone(), request(&st, &p, "Rain")).await.unwrap();
    assert_eq!(t.status, "queued");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!d.path().join("writes").exists(), "claimed while it waits");

    // Replaced before its turn: there is nothing to release.
    let other = start_thread(st.clone(), sink.clone(), request(&st, &p, "Rain again")).await;
    assert!(other.is_ok(), "{:?}", other.err());
    remove_thread(&st, &other.unwrap().id, true, true).await.unwrap();
    sweep(&st, &sink).await;
    assert!(!d.path().join("writes").exists());

    st.store.mark_worker_done(&busy.id, busy.generation).unwrap();
    coordinator::start_queued(&st, &sink).await;
    soon("the claim", || noted(&st, &t.id, "Claimed issue #42") == 1).await;
    let claims = comments(d.path());
    assert_eq!(claims.len(), 1);
    assert!(claims[0].starts_with(&format!("CLAIM lane:claude branch:{} ", t.branch.as_deref().unwrap())), "{claims:?}");

    // Started again, it still has its claim.
    wait_status(&st, &t.id, &["idle", "failed", "waiting_for_you"]).await;
    stop_and_wait(&st, &t.id).await;
    resume(st.clone(), sink.clone(), &t.id, Some("more".into())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(comments(d.path()), claims);
    stop_and_wait(&st, &t.id).await;
}

#[tokio::test]
async fn a_removed_worker_gives_back_only_its_own_claim() {
    for replaced in [false, true] {
        let (d, st, sink, p) = fixture();
        let t = start_thread(st.clone(), sink.clone(), request(&st, &p, "Rain")).await.unwrap();
        soon("the claim", || noted(&st, &t.id, "Claimed issue #42") == 1).await;
        let mut there = comments(d.path());
        if replaced {
            there.push("CLAIM lane:codex branch:codex/other next:Rain".into());
        }
        on_github(d.path(), &there);
        wait_status(&st, &t.id, &["idle", "failed", "waiting_for_you"]).await;
        stop_and_wait(&st, &t.id).await;
        remove_thread(&st, &t.id, true, true).await.unwrap();
        sweep(&st, &sink).await;
        sweep(&st, &sink).await;
        let releases = comments(d.path()).iter().filter(|c| c.starts_with("RELEASE ")).count();
        assert_eq!(releases, usize::from(!replaced));
    }
}

#[tokio::test]
async fn a_release_waits_for_github_and_ends_when_the_work_goes_on() {
    let (d, st, sink, p) = fixture();
    let t = start_thread(st.clone(), sink.clone(), request(&st, &p, "Rain")).await.unwrap();
    soon("the claim", || noted(&st, &t.id, "Claimed issue #42") == 1).await;
    wait_status(&st, &t.id, &["idle", "failed", "waiting_for_you"]).await;
    stop_and_wait(&st, &t.id).await;
    let count = |what: &str| comments(d.path()).iter().filter(|c| c.starts_with(what)).count();

    // GitHub doesn't answer: the release stays planned.
    fs::write(d.path().join("issues.json"), "[]").unwrap();
    issue_claim::not_needed(&st, &st.store.thread(&t.id).unwrap()).unwrap();
    sweep(&st, &sink).await;
    assert_eq!((count("RELEASE "), noted(&st, &t.id, "Council released")), (0, 0));
    on_github(d.path(), &comments(d.path()));
    sweep(&st, &sink).await;
    assert_eq!((count("RELEASE "), noted(&st, &t.id, "Council released issue #42")), (1, 1));

    // Needed after all: its next start claims the issue again.
    on_github(d.path(), &comments(d.path()));
    resume(st.clone(), sink.clone(), &t.id, Some("more".into())).await.unwrap();
    soon("the second claim", || count("CLAIM ") == 2).await;
    wait_status(&st, &t.id, &["idle", "failed", "waiting_for_you"]).await;
    stop_and_wait(&st, &t.id).await;

    // With a pull request the issue is taken, whatever becomes of the worker.
    st.store.conn().execute("UPDATE threads SET pr_url='https://github.com/org/demo/pull/7' WHERE id=?1", [&t.id]).unwrap();
    on_github(d.path(), &comments(d.path()));
    remove_thread(&st, &t.id, true, true).await.unwrap();
    sweep(&st, &sink).await;
    assert_eq!(count("RELEASE "), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cloud_worker_that_is_opened_again_claims_its_issue_again() {
    let (d, st, sink, t) = super::cloud_autopilot_tests::claude_fixture().await;
    fs::write(d.path().join("race"), "stable").unwrap();
    st.store.set_thread_issue(&t.id, N).unwrap();
    note(&st, &sink, &t.id, "Claimed issue #42 on GitHub.");
    st.store.set_thread_status(&t.id, "done", None).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    on_github(d.path(), &[format!("CLAIM lane:claude branch:{} next:Rain", t.branch.as_deref().unwrap())]);
    issue_claim::not_needed(&st, &t).unwrap();
    sweep(&st, &sink).await;
    assert_eq!(noted(&st, &t.id, "Council released issue #42"), 1);
    on_github(d.path(), &[]);
    send(st.clone(), sink.clone(), &t.id, "Needed after all", "Coordinator").await.unwrap();
    soon("the second claim", || comments(d.path()).iter().any(|c| c.starts_with("CLAIM "))).await;
}

/// Somebody else claims the issue while Council's worker waits: theirs to keep, start or removal.
#[tokio::test]
async fn somebody_elses_claim_is_left_alone() {
    let (d, st, sink, p) = fixture();
    on_github(d.path(), &["CLAIM lane:codex branch:someone/else next:Rain".into()]);
    let t = start_thread(st.clone(), sink.clone(), request(&st, &p, "Rain")).await.unwrap();
    soon("the note", || noted(&st, &t.id, "Somebody else has issue #42") == 1).await;
    wait_status(&st, &t.id, &["idle", "failed", "waiting_for_you"]).await;
    stop_and_wait(&st, &t.id).await;
    remove_thread(&st, &t.id, true, true).await.unwrap();
    sweep(&st, &sink).await;
    assert!(!d.path().join("writes").exists());
}

#[tokio::test]
async fn a_claim_passes_to_the_worker_that_goes_on() {
    for first_goes in [false, true] {
        let (d, st, sink, p) = fixture();
        st.settings.write().unwrap().max_workers = 4;
        let a = start_thread(st.clone(), sink.clone(), request(&st, &p, "Rain")).await.unwrap();
        soon("the claim", || noted(&st, &a.id, "Claimed issue #42") == 1).await;
        on_github(d.path(), &comments(d.path()));
        let b = start_thread(st.clone(), sink.clone(), request(&st, &p, "Rain sounds")).await.unwrap();
        soon("the note", || noted(&st, &b.id, "Somebody else has issue #42") == 1).await;
        for t in [&a, &b] {
            wait_status(&st, &t.id, &["idle", "failed", "waiting_for_you"]).await;
            stop_and_wait(&st, &t.id).await;
        }
        let (gone, stays) = if first_goes { (&a, &b) } else { (&b, &a) };
        remove_thread(&st, &gone.id, true, true).await.unwrap();
        sweep(&st, &sink).await;
        let now = comments(d.path());
        assert_eq!(now.len(), if first_goes { 2 } else { 1 }, "{now:?}");
        assert!(now.last().unwrap().contains(&format!("branch:{} ", stays.branch.as_deref().unwrap())), "{now:?}");
        // The last one gives the issue back.
        on_github(d.path(), &now);
        remove_thread(&st, &stays.id, true, true).await.unwrap();
        sweep(&st, &sink).await;
        assert!(comments(d.path()).last().unwrap().starts_with("RELEASE "));
    }
}

/// The comment arrived and its answer was lost: the next start finds it there.
#[tokio::test]
async fn a_claim_that_arrived_is_not_made_again() {
    let (d, st, sink, p) = fixture();
    let t = start_thread(st.clone(), sink.clone(), request(&st, &p, "Rain")).await.unwrap();
    soon("the claim", || noted(&st, &t.id, "Claimed issue #42") == 1).await;
    wait_status(&st, &t.id, &["idle", "failed", "waiting_for_you"]).await;
    stop_and_wait(&st, &t.id).await;
    st.store.conn().execute("UPDATE thread_items SET text='Couldn''t claim issue #42 on GitHub: gh took too long' WHERE text LIKE 'Claimed issue #%'", []).unwrap();
    on_github(d.path(), &comments(d.path()));
    resume(st.clone(), sink.clone(), &t.id, Some("more".into())).await.unwrap();
    soon("the note", || noted(&st, &t.id, "Claimed issue #42") == 1).await;
    assert_eq!(comments(d.path()).len(), 1);
    stop_and_wait(&st, &t.id).await;
}
