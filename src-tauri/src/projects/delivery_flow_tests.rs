//! One owner per deliverable, end to end: real worker processes (the fake CLI of
//! `autopilot_failure_tests`), real Git, the real MCP tools, the real queue and a database on disk
//! that is opened again after a "restart". No provider is contacted.
use super::autopilot_failure_tests::{rig, Rig};
use super::autopilot_tests::until;
use super::*;
use crate::mcp::{Grant, Owner};
use crate::store::{now_ms, Store};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(60);

fn owned(max_workers: u32, reviewers: usize) -> Rig {
    let r = rig(max_workers, reviewers);
    r.st().settings.write().unwrap().single_owner = true;
    // No scenario opens a pull request: there is no GitHub behind these.
    r.st().settings.write().unwrap().github_enabled = false;
    // Everything runs here, also once a Codex account exists.
    r.st().settings.write().unwrap().cloud_first = false;
    r
}

async fn tool(r: &Rig, name: &str, args: Value) -> Result<Value> {
    let grant = Grant { owner: Owner::Coordinator, project_id: r.project.id.clone(), thread_id: "planner".into() };
    let text = crate::mcp::tools::call(r.st(), &grant, name, &args).await?;
    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn as_worker(r: &Rig, id: &str, name: &str, args: Value) -> Result<String> {
    let grant = Grant { owner: Owner::Worker, project_id: r.project.id.clone(), thread_id: id.into() };
    crate::mcp::tools::call(r.st(), &grant, name, &args).await
}

fn brief_for(r: &Rig, title: &str, task: &str, files: &[&str], extra: Value) -> Value {
    let mut args = json!({"title": title, "task": task, "account": r.author.id, "cloud": false, "device": "this", "files": files});
    args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    args
}

async fn spawn(r: &Rig, title: &str, task: &str, files: &[&str], extra: Value) -> String {
    tool(r, "spawn_worker", brief_for(r, title, task, files, extra)).await.unwrap()["id"].as_str().unwrap().to_string()
}

fn save_facts(st: &AppState, id: &str, v: &Value) {
    st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,?2)", [id, &v.to_string()]);
}

/// Critical work runs only on a model whose subscription coverage was confirmed.
fn cover(r: &Rig, a: &Account) {
    let (provider, id) = (a.kind.as_str(), format!("fixture-{}", a.kind.as_str()));
    let row = json!({"id": id, "account_id": a.id, "provider": provider, "source": "offline_fixture", "account_available": true, "verified": true,
        "billing": "unknown", "efforts": ["medium", "high"], "speeds": ["standard"], "capabilities": ["review", "coding", "leadership"]});
    let c = r.st().store.conn();
    c.execute("INSERT INTO orchestration_subscription VALUES(?1,?2,?3,'local',0,?4,1)", rusqlite::params![a.id, provider, id, i64::MAX]).unwrap();
    c.execute("INSERT INTO orchestration_models VALUES(?1,?2,?3)", rusqlite::params![a.id, id, row.to_string()]).unwrap();
}

fn thread(r: &Rig, id: &str) -> Thread {
    r.st().store.thread(id).unwrap()
}

fn head(r: &Rig, id: &str) -> String {
    publication::local_head(&thread(r, id)).unwrap()
}

/// Reviewers whose turn is waiting for an answer, with their target and the commit they are bound to.
fn waiting(r: &Rig) -> Vec<(Thread, String, String, std::path::PathBuf)> {
    let mut out: Vec<(Thread, String, String, std::path::PathBuf)> = vec![];
    for entry in std::fs::read_dir(r.control()).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(pid) = name.strip_prefix("ready.") else { continue };
        let release = r.control().join(format!("release.{pid}"));
        if release.exists() {
            continue;
        }
        // By its session: two reviewers of critical work have the very same task.
        let session = format!("lifecycle-{pid}");
        let Some(t) = r.threads().into_iter().find(|t| t.profile == "read_only" && t.status == "working" && t.session_id.as_deref() == Some(&session)) else { continue };
        let round = delivery::round(&r.st().store, &t.id).unwrap();
        let target = autopilot::review_target(r.st(), &t).or_else(|| round.as_ref().map(|r| r.target.clone())).unwrap();
        let sha = round.map_or_else(|| head(r, &target), |r| r.sha);
        out.push((t, target, sha, release));
    }
    out.sort_by_key(|(t, ..)| t.number);
    out
}

/// Record a verdict as this reviewer and end its turn.
async fn answer(r: &Rig, w: &(Thread, String, String, std::path::PathBuf), extra: Value) -> Result<String> {
    let mut args = json!({"id": w.1, "expected_sha": w.2, "passed": true, "summary": "Read it all.",
        "checked": [{"requirement": "The task", "how": "Read the diff", "evidence": "work.txt:1"}]});
    args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let said = as_worker(r, &w.0.id, "record_review", args).await?;
    std::fs::write(&w.3, "").unwrap();
    Ok(said)
}

async fn next_review(r: &Rig, count: usize) -> Vec<(Thread, String, String, std::path::PathBuf)> {
    let deadline = Instant::now() + LIMIT;
    loop {
        let w = waiting(r);
        if w.len() >= count {
            return w;
        }
        assert!(Instant::now() < deadline, "no review: {:?}", r.summary());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Pass every review and run heartbeats until `done`.
async fn finish(r: &Rig, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !done() {
        for w in waiting(r) {
            // The next loop sees a refusal's cause.
            let _ = answer(r, &w, json!({})).await;
        }
        heartbeat::tick(r.st(), &r.st().sink(), now_ms(), false).await;
        assert!(Instant::now() < deadline, "timed out waiting for {what}: {:?}", r.summary());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Several heartbeats with nothing to wait for: what would start by itself has started.
async fn beats(r: &Rig, n: usize) {
    for _ in 0..n {
        heartbeat::tick(r.st(), &r.st().sink(), now_ms(), false).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

fn finding(problem: &str) -> Value {
    json!({"problem": problem, "steps": "Run it with an empty input", "acceptance": "The new test passes", "evidence": "work.txt:1"})
}

fn overview(r: &Rig, id: &str) -> Value {
    delivery::overview_of(r.st(), &thread(r, id), now_ms()).unwrap()
}

// ---- 1: one feature, one owner -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_owner_takes_a_feature_across_areas_to_a_reviewed_branch() {
    let r = owned(4, 1);
    let files = ["src/shell", "src/settings", "src/chat"];
    let id = spawn(&r, "Quiet mode", "Add quiet mode. [checkpoint] writes:src/shell/bar.rs,src/settings/quiet.rs,src/chat/mute.rs", &files, json!({"acceptance": "Quiet mode mutes the shell and chat"})).await;

    // The checkpoint ends a turn with committed work. It is nobody's business yet.
    until("the checkpoint", LIMIT, || delivery::events(&r.st().store, &id).unwrap().iter().any(|e| e.kind == "status" && e.body["new"] == "idle").then_some(())).await;
    until("the hand-in", LIMIT, || delivery::ready_sha(&r.st().store, &id).unwrap()).await;
    let w = next_review(&r, 1).await;
    let wt = thread(&r, &id).worktree_path.unwrap();
    let commits = git::git(Path::new(&wt), &["rev-list", "--count", "main..HEAD"]).unwrap();
    assert_eq!(commits.trim(), "2", "the checkpoint and the rest are on one branch");
    assert_eq!(w[0].2, head(&r, &id), "only the commit that was handed in is reviewed");
    assert!(w[0].0.task.contains("the one full review"), "{}", w[0].0.task);
    for f in ["src/shell/bar.rs", "src/settings/quiet.rs", "src/chat/mute.rs"] {
        git::git(Path::new(&wt), &["cat-file", "-e", &format!("HEAD:{f}")]).expect("the branch has the real source");
    }
    // A second, manual review of the same commit is refused.
    let twice = tool(&r, "spawn_worker", json!({"title": "Review", "task": "Independently review", "review_of": id, "permission_profile": "read_only", "account": r.reviewers[0].id, "cloud": false, "device": "this"})).await;
    assert!(twice.unwrap_err().to_string().contains("already under way"));

    answer(&r, &w[0], json!({})).await.unwrap();
    until("the work to be done", LIMIT, || (r.status(&id) == "done").then_some(())).await;
    assert_eq!(r.threads().iter().filter(|t| t.profile != "read_only").count(), 1, "one worker did all of it");
    assert_eq!(r.reviewers_of(&id).len(), 1);
    assert_eq!(r.launches_in(&id), 1, "the same session went on after its checkpoint");
    let o = overview(&r, &id);
    assert_eq!((&o["review"], &o["assignment"]), (&json!("passed"), &json!("closed")));
    assert!(o["metrics"]["to_pr_ready_ms"].is_i64() && o["metrics"]["reviews"] == 1, "{o}");
    r.assert_everything_kept();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn work_that_was_never_handed_in_is_never_reviewed() {
    let r = owned(3, 1);
    let id = spawn(&r, "Asks", "Do it. [question]", &["a"], json!({})).await;
    finish(&r, "the coordinator to hear", || r.actions(&id).iter().any(|a| a == "not-ready")).await;
    beats(&r, 3).await;
    assert!(r.reviewers_of(&id).is_empty());
    assert_eq!(r.actions(&id).iter().filter(|a| *a == "ask-ready").count(), 1, "asked once per commit");
    let review = json!({"title": "Review", "task": "Independently review", "review_of": id, "permission_profile": "read_only", "account": r.reviewers[0].id, "cloud": false, "device": "this"});
    let refused = tool(&r, "spawn_worker", review).await.unwrap_err().to_string();
    assert!(refused.contains("hasn't handed this commit in"), "{refused}");
    // The coordinator read it and vouches for it.
    tool(&r, "ready_for_review", json!({"id": id})).await.unwrap();
    finish(&r, "the work to finish", || r.status(&id) == "done").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_owner_gets_more_files_without_a_restart_and_nobody_elses() {
    let r = owned(3, 1);
    let a = spawn(&r, "Owner", "[hang] a", &["src/a"], json!({"scope": ["src/shared"]})).await;
    let b = spawn(&r, "Other", "[hang] b", &["src/b"], json!({})).await;
    as_worker(&r, &a, "expand_files", json!({"files": ["src/shared/x.rs"]})).await.unwrap();
    let outside = as_worker(&r, &a, "expand_files", json!({"files": ["src/c"]})).await.unwrap_err().to_string();
    assert!(outside.contains("outside the scope"), "{outside}");
    let taken = tool(&r, "expand_files", json!({"id": a, "files": ["src/c", "src/b/y.rs"]})).await.unwrap_err().to_string();
    assert!(taken.contains("Other"), "{taken}");
    assert_eq!(delivery::extra_files(&r.st().store, &a).unwrap(), ["src/shared/x.rs"], "all or nothing");
    assert!(as_worker(&r, &a, "expand_files", json!({"id": b, "files": ["src/shared/z.rs"]})).await.is_err(), "only for its own work");
    // Others see the new reservation.
    let c = spawn(&r, "Late", "c", &["src/shared"], json!({})).await;
    assert_eq!(r.status(&c), "queued");
    assert_eq!(r.launches_in(&a), 1);
    std::fs::write(r.control().join("unhang"), "").unwrap();
    finish(&r, "all three", || [&a, &b, &c].iter().all(|id| r.status(id) == "done")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_part_lands_in_its_owners_branch_before_the_one_review() {
    let r = owned(4, 1);
    let owner = spawn(&r, "Whole", "Build it. [hang] writes:src/core.rs", &["src/core.rs"], json!({})).await;
    let part = |files: &[&str], extra: Value| brief_for(&r, "Icons", "Draw them. writes:src/icons.rs", files, extra);
    for (args, why) in [
        (part(&["src/icons.rs"], json!({"part_of": owner})), "needs `output`"),
        (part(&["src"], json!({"part_of": owner, "output": "icons", "why_parallel": "slow"})), "overlaps"),
        (part(&["src/icons.rs"], json!({"output": "icons"})), "only go with part_of"),
    ] {
        let e = tool(&r, "spawn_worker", args).await.unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
    }
    let id = tool(&r, "spawn_worker", part(&["src/icons.rs"], json!({"part_of": owner, "output": "The icon set", "why_parallel": "It takes an hour and touches nothing else"}))).await.unwrap()["id"].as_str().unwrap().to_string();
    until("the part to be handed over", LIMIT, || (delivery::part(&r.st().store, &id).unwrap().unwrap().state == "handed").then_some(())).await;
    // Handed over is not taken in: the part stays open, and nobody may call it finished.
    assert_ne!(r.status(&id), "done");
    assert!(tool(&r, "mark_worker_done", json!({"id": id, "reason": "looks done"})).await.unwrap_err().to_string().contains("hasn't taken in"));
    let depends = tool(&r, "spawn_worker", brief_for(&r, "Next", "x", &["z"], json!({"dependencies": [id]}))).await.unwrap_err().to_string();
    assert!(depends.contains("never lands by itself"), "{depends}");
    let sha = head(&r, &id);
    std::fs::write(r.control().join("unhang"), "").unwrap();
    let w = next_review(&r, 1).await;
    assert_eq!(w[0].1, owner);
    let wt = thread(&r, &owner).worktree_path.unwrap();
    git::git(Path::new(&wt), &["merge-base", "--is-ancestor", &sha, &w[0].2]).expect("the reviewed commit contains the part");
    answer(&r, &w[0], json!({})).await.unwrap();
    until("both to finish", LIMIT, || (r.status(&owner) == "done" && r.status(&id) == "done").then_some(())).await;
    assert!(r.reviewers_of(&id).is_empty(), "a part gets no review of its own");
    assert!(auto_publish::held(r.st(), &id).is_some(), "nor a pull request");
}

// ---- 2: independent work, stale and uncertain reservations ---------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unrelated_work_goes_on_beside_stale_and_uncertain_writers() {
    let r = owned(4, 1);
    let st = r.st();
    // A Codex cloud task whose stream was lost: `hours` ago it last showed anything.
    let lost = |title: &str, file: &str, hours: i64| {
        let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex)
            .unwrap_or_else(|| st.store.add_account(BackendKind::Codex, "codex", Some(&r._root.path().join("codex"))).unwrap());
        let t = st.store.create_thread(&r.project.id, title, "x", "codex", &account.id, None, "edit_in_worktree", "coordinator").unwrap();
        let at = now_ms() - hours * 3_600_000;
        let monitor = crate::store::CloudMonitor { state: "unknown".into(), since: at, last_event: Some(at), disconnected: true,
            disconnect: Some(crate::store::CloudDisconnect { cause: crate::store::CloudDisconnectCause::StreamError, at, turn: None, item: None, task: None, last_progress: None, exit_code: None, noticed: Default::default() }), ..Default::default() };
        st.store.conn().execute("UPDATE threads SET cloud=1,cloud_phase='sent',status='working',session_id=?2,cloud_monitor=?3,updated_at=?4,branch=?5 WHERE id=?1",
            rusqlite::params![t.id, format!("task-{title}"), serde_json::to_string(&monitor).unwrap(), at, format!("codex/{file}")]).unwrap();
        save_facts(st, &t.id, &json!({"files": [file]}));
        delivery::enrol(&st.store, &t, &json!({"enrol": true})).unwrap();
        t.id
    };
    let fresh = lost("Fresh", "src/f", 1);
    let stale = lost("Stale", "src/s", 30);
    // Two independent tasks run at the same time, whatever the lost ones do.
    let a = spawn(&r, "A", "[hang]", &["src/a"], json!({})).await;
    let b = spawn(&r, "B", "[hang]", &["src/b"], json!({})).await;
    let deadline = Instant::now() + LIMIT;
    while r.status(&a) != "working" || r.status(&b) != "working" {
        assert!(Instant::now() < deadline, "{:?} {:?} {:?}", thread(&r, &fresh), r.summary(), [&a, &b].map(|id| queue::waiting_for(st, &thread(&r, id))));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // An hour of silence proves nothing: its files wait. After a day they are free.
    let blocked = spawn(&r, "SameFile", "x", &["src/f"], json!({})).await;
    let free = spawn(&r, "OldFile", "x", &["src/s"], json!({})).await;
    assert_eq!(r.status(&blocked), "queued", "a writer that may still be there isn't duplicated");
    assert_ne!(r.status(&free), "queued");
    // Letting the files go finished nothing: it is still open, and what depends on it waits.
    let dependent = spawn(&r, "Dependent", "x", &["src/d"], json!({"dependencies": [stale]})).await;
    beats(&r, 2).await;
    assert_ne!(r.status(&stale), "done");
    assert_eq!(r.status(&dependent), "queued");
    let o = overview(&r, &stale);
    assert_eq!((&o["assignment"], &o["execution"], &o["files"]["held"]), (&json!("open"), &json!("disconnected"), &json!(false)), "{o}");
    assert_eq!(overview(&r, &fresh)["files"]["held"], true);
    std::fs::write(r.control().join("unhang"), "").unwrap();
    finish(&r, "the unrelated work", || [&a, &b, &free].iter().all(|id| r.status(id) == "done")).await;
}

// ---- 3: crashes between a claim and its receipt ---------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_repeated_request_finds_the_first_worker_also_after_a_restart() {
    let r = owned(3, 1);
    let args = brief_for(&r, "Once", "[hang]", &["a"], json!({"request_id": "ask-1"}));
    let (one, two) = tokio::join!(tool(&r, "spawn_worker", args.clone()), tool(&r, "spawn_worker", args.clone()));
    // Whichever came second got the same worker, or was told that it is being started.
    let ids: Vec<_> = [one, two].into_iter().filter_map(|v| v.ok()).map(|v| v["id"].clone()).collect();
    assert!(!ids.is_empty() && ids.iter().all(|i| *i == ids[0]), "{ids:?}");
    // Its answer was lost, and Council restarted: the same question has the same answer.
    let again = Store::open(&r._root.path().join("council.db")).unwrap();
    delivery::restarted(&again);
    assert_eq!(delivery::request(&again, &r.project.id, "id:ask-1", true).unwrap(), delivery::Request::Existing(ids[0].as_str().unwrap().into()));
    let same = tool(&r, "spawn_worker", args.clone()).await.unwrap();
    assert_eq!((&same["id"], &same["existing"]), (&ids[0], &json!(true)));
    // Without an ID the text is what makes it the same.
    let mut plain = args;
    plain.as_object_mut().unwrap().remove("request_id");
    let first = tool(&r, "spawn_worker", plain.clone()).await.unwrap()["id"].clone();
    assert_eq!(tool(&r, "spawn_worker", plain).await.unwrap()["id"], first);
    assert_eq!(r.threads().len(), 2);
    let log = delivery::events(&r.st().store, first.as_str().unwrap()).unwrap();
    assert_eq!(log.iter().filter(|e| e.kind == "duplicate").count(), 1);
    std::fs::write(r.control().join("unhang"), "").unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_correction_that_meets_a_taken_file_stays_due_and_arrives_once() {
    let r = owned(4, 1);
    let id = spawn(&r, "Fix", "Do it.", &["src/a"], json!({})).await;
    let w = next_review(&r, 1).await;
    // While it is in review its files are free, and somebody else takes them.
    let other = spawn(&r, "Rival", "[hang]", &["src/a"], json!({})).await;
    until("the rival to run", LIMIT, || (r.status(&other) == "working").then_some(())).await;
    answer(&r, &w[0], json!({"passed": false, "summary": "Panics.", "findings": [finding("Empty input panics")]})).await.unwrap();
    until("the correction to be held", LIMIT, || autopilot::is_held(r.st(), &id).then_some(())).await;
    beats(&r, 3).await;
    let o = overview(&r, &id);
    assert_eq!(o["next"], json!({"who": "council", "action": "Send F1 back to the owner"}), "{o}");
    assert!(o["blockers"][0].as_str().unwrap().contains("wait to be sent"), "{o}");
    assert_eq!(delivery::open_ids(&r.st().store, &id).unwrap(), ["F1"]);
    std::fs::write(r.control().join("unhang"), "").unwrap();
    until("the correction", LIMIT, || delivery::events(&r.st().store, &id).unwrap().iter().any(|e| e.kind == "correction").then_some(())).await;
    let deadline = Instant::now() + LIMIT;
    while r.status(&id) != "done" {
        for w in waiting(&r) {
            let resolved = delivery::open_ids(&r.st().store, &w.1).unwrap();
            let _ = answer(&r, &w, json!({"resolved": resolved})).await;
        }
        heartbeat::tick(r.st(), &r.st().sink(), now_ms(), false).await;
        assert!(Instant::now() < deadline, "{:?}", r.summary());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(delivery::events(&r.st().store, &id).unwrap().iter().filter(|e| e.kind == "correction").count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_replacement_never_starts_after_the_verdict_is_in() {
    let r = owned(3, 1);
    let id = spawn(&r, "Work", "Do it.", &["a"], json!({})).await;
    let w = next_review(&r, 1).await;
    // A replacement that was queued while the first reviewer seemed lost.
    let st = r.st();
    let spare = st.store.create_thread(&r.project.id, "Spare review", "Independently review", "claude", &r.reviewers[0].id, None, "read_only", "coordinator").unwrap();
    save_facts(st, &spare.id, &json!({"review_of": id}));
    delivery::enrol(&st.store, &spare, &json!({"review": {"target": id, "sha": w[0].2, "mode": "full"}})).unwrap();
    st.store.set_thread_status(&spare.id, "queued", None).unwrap();
    assert!(autopilot::stale_review(st, &thread(&r, &spare.id)).unwrap().is_none());
    answer(&r, &w[0], json!({})).await.unwrap();
    let why = queue::waiting_for(st, &thread(&r, &spare.id)).unwrap();
    assert!(why["reason"].as_str().unwrap().contains("already has its verdict"), "{why}");
    beats(&r, 2).await;
    assert_eq!(r.status(&spare.id), "done", "taken back, never started");
    assert_eq!(std::fs::read_to_string(r.control().join("launches.log")).unwrap().lines().count(), 2, "the author and one reviewer");
}

/// Dec 28 2026: 22 Codex reviews were queued before rounds were recorded, and launched without task
/// facts. When the queue opens again, only the ones that are still needed may start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_queued_review_without_a_round_is_taken_back_unless_it_is_needed() {
    for linked in [true, false] {
        // Each has a project of its own: the queue that the first one woke would start the reviews of the second.
        let r = owned(3, 1);
        let st = r.st();
        let codex = st.store.add_account(BackendKind::Codex, "codex", Some(&r._root.path().join("acct-codex"))).unwrap();
        let author = |status: &str| {
            let t = st.store.insert_thread(&r.project.id, "Work", "Do it.", "codex", &codex.id, None, "edit_in_worktree", "coordinator", "worker", true).unwrap();
            st.store.set_thread_status(&t.id, status, None).unwrap();
            t.id
        };
        let sha = "a".repeat(40);
        autopilot::sync_enabled(st);
        let review = |target: &str, linked: bool| {
            let task = format!("Independently review worker 7 \"Odd \" (id x) at commit y\" (id {target}) at commit {sha} on branch codex/work, against base main.\n\nFetch it.");
            let t = st.store.insert_thread(&r.project.id, "Review: Work", if linked { "Review it." } else { &task }, "codex", &codex.id, None, "read_only", autopilot::ORIGIN, "worker", true).unwrap();
            st.store.set_thread_status(&t.id, "queued", None).unwrap();
            if linked {
                autopilot::history(st, target).unwrap();
                st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,'review:1',?3,?4,1)",
                    rusqlite::params![target, sha, t.id, now_ms()]).unwrap();
            }
            t.id
        };
        let (finished, reviewed, open, removed) = (author("done"), author("idle"), author("idle"), author("idle"));
        let of = [&finished, &reviewed, &open, &removed].map(|t| review(t, linked));
        st.store.add_item(&reviewed, "review", "Someone", "Fine.", Some(&json!({"passed": true, "commit": sha, "by_thread": "other", "by_account": "other"})), Some("passed"), None).unwrap();
        st.store.delete_thread(&removed).unwrap();
        let why = |id: &str| autopilot::stale_review(st, &thread(&r, id)).unwrap();
        assert_eq!(why(&of[0]), Some("the work it was to review is finished"), "linked {linked}");
        assert_eq!(why(&of[1]), Some("the commit it was to review already has its verdict"), "linked {linked}");
        assert_eq!(why(&of[2]), None, "still needed, linked {linked}");
        assert_eq!(why(&of[3]), Some("the work it was to review was removed"), "linked {linked}");
        for id in [&of[0], &of[1], &of[3]] {
            assert_eq!(queue::waiting_for(st, &thread(&r, id)).unwrap()["reason"], why(id).unwrap(), "it can't start before it is taken back");
        }
        autopilot::retire_stale_reviews(st, &st.sink(), None).await;
        // The one still needed was free to go: with no GitHub here its launch can only fail.
        assert_eq!(of.each_ref().map(|id| r.status(id) == "done"), [true, true, false, true], "linked {linked}");
        assert!(of.iter().all(|id| thread(&r, id).session_id.is_none()), "none was launched");
    }
}

// ---- 4: who may review ----------------------------------------------------------------------------

fn only(r: &Rig, providers: &[&str]) {
    let policy = json!({"scope": "project", "project_id": r.project.id, "policy": {"review_providers": providers}});
    crate::orchestration::save(&r.st().store, &policy).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn excluded_providers_never_review_on_any_route() {
    let r = owned(3, 0);
    let codex = r.st().store.add_account(BackendKind::Codex, "codex", Some(&r._root.path().join("codex"))).unwrap();
    only(&r, &["claude"]);
    cover(&r, &r.author);
    cover(&r, &codex);
    // Only the author's own Claude account is left, and critical work needs two others.
    let id = spawn(&r, "Critical", "Do it.", &["a"], json!({"risk": "critical"})).await;
    until("the wait to be told", LIMIT, || r.actions(&id).iter().any(|a| a.starts_with("no-reviewer:")).then_some(())).await;
    let count = || r.threads().iter().filter(|t| t.profile == "read_only").count();
    beats(&r, 3).await;
    // A restart changes nothing about it.
    autopilot::reconcile(r.st(), &r.st().sink()).await;
    assert!(r.threads().iter().all(|t| t.backend != "codex"), "{:?}", r.summary());
    assert!(!r.actions(&id).iter().any(|a| a == "escalate"));
    let o = overview(&r, &id);
    assert!(o["blockers"][0].as_str().unwrap().contains("only claude may review"), "{o}");
    assert_ne!(o["review"], "passed");
    let started = count();
    // Not by hand either, nor by a pass from outside.
    let by_hand = tool(&r, "spawn_worker", json!({"title": "R", "task": "Independently review", "review_of": id, "permission_profile": "read_only", "account": codex.id, "cloud": false, "device": "this"})).await.unwrap_err().to_string();
    assert!(by_hand.contains("doesn't let codex review"), "{by_hand}");
    let outsider = r.st().store.create_thread(&r.project.id, "Outsider", "x", "codex", &codex.id, None, "read_only", "coordinator").unwrap();
    let pass = as_worker(&r, &outsider.id, "record_review", json!({"id": id, "expected_sha": head(&r, &id), "passed": true, "summary": "ok"})).await.unwrap_err().to_string();
    assert!(pass.contains("doesn't let codex review"), "{pass}");
    assert!(review_gate(r.st(), &thread(&r, &id)).await.is_err());
    r.st().store.delete_thread(&outsider.id).unwrap();
    // Two more Claude accounts: it goes on by itself, with two reviews of the same commit.
    for n in 0..2 {
        cover(&r, &r.st().store.add_account(BackendKind::Claude, &format!("late-{n}"), Some(&r._root.path().join(format!("late-{n}")))).unwrap());
    }
    finish(&r, "two reviews", || r.status(&id) == "done").await;
    assert_eq!(count() - started, 2 - started.min(2), "{:?}", r.summary());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_computer_holds_no_cloud_work_back() {
    let r = owned(1, 1);
    let local = spawn(&r, "Local", "[hang]", &["a"], json!({})).await;
    until("it to run", LIMIT, || (r.status(&local) == "working").then_some(())).await;
    let account = r.st().store.add_account(BackendKind::Codex, "codex", Some(&r._root.path().join("codex"))).unwrap();
    let t = r.st().store.create_thread(&r.project.id, "Cloud", "x", "codex", &account.id, None, "edit_in_worktree", "coordinator").unwrap();
    save_facts(r.st(), &t.id, &json!({"files": ["b"]}));
    r.st().store.conn().execute("UPDATE threads SET cloud=1,status='queued' WHERE id=?1", [&t.id]).unwrap();
    assert_eq!(crate::orchestration::dispatch::hold(r.st(), &thread(&r, &t.id)).unwrap(), None);
    r.st().store.conn().execute("UPDATE threads SET cloud=0 WHERE id=?1", [&t.id]).unwrap();
    assert!(crate::orchestration::dispatch::hold(r.st(), &thread(&r, &t.id)).unwrap().is_some(), "local work waits for the slot");
    r.st().store.delete_thread(&t.id).unwrap();
    std::fs::write(r.control().join("unhang"), "").unwrap();
}

// ---- 5: one whole review, then only its findings -------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_whole_review_one_correction_and_a_recheck_of_the_findings_only() {
    let r = owned(3, 1);
    let id = spawn(&r, "Export", "Do it.", &["a"], json!({})).await;
    let w = next_review(&r, 1).await;
    let vague = answer(&r, &w[0], json!({"passed": false, "summary": "Bad.", "findings": [{"problem": "It is slow"}]})).await.unwrap_err().to_string();
    assert!(vague.contains("steps that reproduce it"), "{vague}");
    let first = w[0].2.clone();
    answer(&r, &w[0], json!({"passed": false, "summary": "Two problems.", "findings": [finding("Empty input panics"), finding("The file handle leaks")]})).await.unwrap();
    let w = next_review(&r, 1).await;
    assert_ne!(w[0].2, first);
    let sent: Vec<String> = r.st().store.items(&id, None).unwrap().into_iter().filter(|i| i.text.contains("An independent review of your commit")).map(|i| i.text).collect();
    assert_eq!(sent.len(), 1, "one handoff for both");
    assert!(sent[0].contains("F1") && sent[0].contains("F2") && sent[0].contains("Done when: The new test passes"), "{}", sent[0]);
    let task = &w[0].0.task;
    assert!(task.contains("This is a recheck") && task.contains(&format!("git diff {first}..{}", w[0].2)) && task.contains("F2"), "{task}");

    // A recheck can't turn into a second whole review, nor pass over a finding.
    let wider = answer(&r, &w[0], json!({"passed": false, "summary": "More.", "resolved": ["F1", "F2"], "findings": [finding("The menu is misaligned")]})).await.unwrap_err().to_string();
    assert!(wider.contains("needs its kind") && wider.contains("report it as unrelated"), "{wider}");
    let silent = answer(&r, &w[0], json!({"resolved": ["F1"]})).await.unwrap_err().to_string();
    assert!(silent.contains("The file handle leaks"), "{silent}");
    assert_eq!(delivery::open_ids(&r.st().store, &id).unwrap(), ["F1", "F2"], "a refused verdict changes nothing");
    answer(&r, &w[0], json!({"resolved": ["F1", "F2"], "unrelated": [{"title": "The menu is misaligned", "detail": "Also before this change"}]})).await.unwrap();
    until("the work to be done", LIMIT, || (r.status(&id) == "done").then_some(())).await;
    let parked = r.st().store.parked(&r.project.id).unwrap();
    assert_eq!(parked.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(), ["The menu is misaligned"]);
    assert_eq!(r.reviewers_of(&id).len(), 2, "one whole review and one recheck");
    let m = &overview(&r, &id)["metrics"];
    assert_eq!((&m["reviews"], &m["correction_rounds"]), (&json!(2), &json!(1)));
}

// ---- 6: critical work, disagreement and late verdicts ----------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disagreement_and_late_verdicts_unlock_nothing() {
    let r = owned(6, 3);
    for a in r.reviewers.iter().chain([&r.author]) {
        cover(&r, a);
    }
    let id = spawn(&r, "Payments", "Do it.", &["a"], json!({"risk": "critical"})).await;
    let w = next_review(&r, 2).await;
    assert_ne!(w[0].0.account_id, w[1].0.account_id, "{:?} {:?}", autopilot::history(r.st(), &id), r.st().store.items(&id, None).unwrap().iter().map(|i| i.text.clone()).collect::<Vec<_>>());
    assert!(w.iter().all(|w| w.0.task.contains("the one full review")), "both read all of it");
    let old = w[0].2.clone();
    // One fails. The other is still reading, so the author doesn't get half of the findings.
    answer(&r, &w[0], json!({"passed": false, "summary": "Rounds wrong.", "findings": [finding("Rounds down")]})).await.unwrap();
    beats(&r, 2).await;
    assert_eq!(delivery::events(&r.st().store, &id).unwrap().iter().filter(|e| e.kind == "correction").count(), 0, "{:?} {:?}", r.summary(), autopilot::history(r.st(), &id));
    // The other one passes the same commit. That doesn't answer the failure.
    answer(&r, &w[1], json!({})).await.unwrap();
    let gate = review_gate(r.st(), &thread(&r, &id)).await.err().unwrap().to_string();
    assert!(!gate.is_empty());
    assert_ne!(r.status(&id), "done");
    assert_eq!(delivery::open_ids(&r.st().store, &id).unwrap(), ["F1"]);

    let w = next_review(&r, 2).await;
    let new = w[0].2.clone();
    assert_ne!(new, old);
    // A verdict about the old commit, whichever way it goes, unlocks nothing now.
    let late = as_worker(&r, &w[0].0.id, "record_review", json!({"id": id, "expected_sha": old, "passed": true, "summary": "ok", "resolved": ["F1"]})).await;
    assert!(late.is_err());
    assert_eq!(delivery::open_ids(&r.st().store, &id).unwrap(), ["F1"]);
    // One reviewer ends without a verdict: the work still needs two passes.
    std::fs::write(&w[0].3, "").unwrap();
    answer(&r, &w[1], json!({"resolved": ["F1"]})).await.unwrap();
    beats(&r, 2).await;
    assert_ne!(r.status(&id), "done", "one pass isn't enough");
    let deadline = Instant::now() + LIMIT;
    while r.status(&id) != "done" {
        for w in waiting(&r) {
            let _ = answer(&r, &w, json!({"resolved": ["F1"]})).await;
        }
        heartbeat::tick(r.st(), &r.st().sink(), now_ms(), false).await;
        assert!(Instant::now() < deadline, "{:?} {:?}", r.summary(), r.actions(&id));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let passes: std::collections::HashSet<String> = r.st().store.items(&id, None).unwrap().into_iter()
        .filter(|i| i.kind == "review").filter_map(|i| i.data).filter(|d| d["passed"] == true && d["commit"] == new.as_str())
        .map(|d| d["by_account"].as_str().unwrap().to_string()).collect();
    assert_eq!(passes.len(), 2, "two accounts passed the final commit");
    assert_eq!(head(&r, &id), new);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_failure_keeps_its_findings_for_the_next_review() {
    let r = owned(3, 1);
    let id = spawn(&r, "Moves", "Do it.", &["a"], json!({})).await;
    let w = next_review(&r, 1).await;
    let wt = thread(&r, &id).worktree_path.unwrap();
    git::git(Path::new(&wt), &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "more"]).unwrap();
    let said = answer(&r, &w[0], json!({"passed": false, "summary": "Panics.", "findings": [finding("Empty input panics")]})).await.unwrap();
    assert!(said.contains("doesn't count for its new commit") && said.contains("kept"), "{said}");
    assert_eq!(delivery::open_ids(&r.st().store, &id).unwrap(), ["F1"]);
    tool(&r, "ready_for_review", json!({"id": id})).await.unwrap();
    let w = next_review(&r, 1).await;
    assert_eq!(w[0].2, head(&r, &id));
    assert!(answer(&r, &w[0], json!({})).await.unwrap_err().to_string().contains("Empty input panics"));
    answer(&r, &w[0], json!({"resolved": ["F1"]})).await.unwrap();
    until("the work to be done", LIMIT, || (r.status(&id) == "done").then_some(())).await;
}

/// One of two passes doesn't settle the new commit, so what the old one failed for stays open.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_failure_of_critical_work_outlives_the_first_of_two_passes() {
    let r = owned(6, 3);
    for a in r.reviewers.iter().chain([&r.author]) {
        cover(&r, a);
    }
    let id = spawn(&r, "Payments", "Do it.", &["a"], json!({"risk": "critical"})).await;
    let old = next_review(&r, 2).await;
    let wt = thread(&r, &id).worktree_path.unwrap();
    git::git(Path::new(&wt), &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "more"]).unwrap();
    tool(&r, "ready_for_review", json!({"id": id})).await.unwrap();
    let new = head(&r, &id);
    // The other old reviewer ends without a word, which frees its slot.
    std::fs::write(&old[1].3, "").unwrap();
    let mut at_new = vec![];
    let deadline = Instant::now() + LIMIT;
    while at_new.len() < 2 {
        heartbeat::tick(r.st(), &r.st().sink(), now_ms(), false).await;
        at_new = waiting(&r).into_iter().filter(|w| w.2 == new).collect();
        assert!(Instant::now() < deadline, "{:?} {:?}", r.summary(), r.actions(&id));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    answer(&r, &at_new[0], json!({})).await.unwrap();
    let said = answer(&r, &old[0], json!({"passed": false, "summary": "Panics.", "findings": [finding("Empty input panics")]})).await.unwrap();
    assert!(said.contains("kept"), "{said}");
    assert_eq!(delivery::open_ids(&r.st().store, &id).unwrap(), ["F1"]);
    // The second pass has to answer it, and only then is the work accepted.
    assert!(answer(&r, &at_new[1], json!({})).await.unwrap_err().to_string().contains("Empty input panics"));
    assert_ne!(r.status(&id), "done");
    answer(&r, &at_new[1], json!({"resolved": ["F1"]})).await.unwrap();
    let deadline = Instant::now() + LIMIT;
    while r.status(&id) != "done" {
        assert!(Instant::now() < deadline, "{:?} {:?} {:?}", r.summary(), autopilot::history(r.st(), &id), r.st().store.items(&id, None).unwrap().iter().map(|i| format!("{} {} {:?}", i.kind, i.text, i.data)).collect::<Vec<_>>());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(delivery::open_ids(&r.st().store, &id).unwrap().is_empty());
}

// ---- 7: pause ---------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_starts_nothing_and_loses_nothing_until_it_is_resumed() {
    let r = owned(2, 1);
    let st = r.st();
    let running = spawn(&r, "Running", "Do it. [hang]", &["a"], json!({})).await;
    until("it to run", LIMIT, || (r.status(&running) == "working" && r.control().join("launches.log").exists()).then_some(())).await;
    let queued = spawn(&r, "Queued", "Do it.", &["a"], json!({})).await;
    assert_eq!(r.status(&queued), "queued");
    let cloud = {
        let account = st.store.add_account(BackendKind::Codex, "codex", Some(&r._root.path().join("codex"))).unwrap();
        let t = st.store.create_thread(&r.project.id, "Cloud", "x", "codex", &account.id, None, "edit_in_worktree", "coordinator").unwrap();
        st.store.conn().execute("UPDATE threads SET cloud=1,status='stopped',session_id='task-1',branch='codex/x' WHERE id=?1", [&t.id]).unwrap();
        save_facts(st, &t.id, &json!({"files": ["c"]}));
        delivery::enrol(&st.store, &t, &json!({"enrol": true})).unwrap();
        t.id
    };
    tool(&r, "schedule_followup", json!({"minutes": 1, "note": "Look at the queue"})).await.unwrap();

    let paused = tool(&r, "pause_project", json!({"reason": "the user said stop"})).await.unwrap();
    assert_eq!(paused["reminders_cancelled"], 1);
    assert_eq!(paused["stopped"][0]["confirmed"], true, "{paused}");
    assert_eq!((&paused["remote"][0]["id"], &paused["remote"][0]["execution"]), (&json!(cloud), &json!("disconnected")), "only Council's monitoring ended: {paused}");
    assert_eq!(r.status(&running), "stopped");
    let branch = thread(&r, &running).branch;
    std::fs::write(r.control().join("unhang"), "").unwrap();
    let launches = || std::fs::read_to_string(r.control().join("launches.log")).unwrap().lines().count();
    let (before, threads) = (launches(), r.threads().len());
    for (name, args) in [("spawn_worker", brief_for(&r, "New", "x", &["z"], json!({}))), ("message_worker", json!({"id": running, "text": "go on"})), ("schedule_followup", json!({"minutes": 1, "note": "x"}))] {
        assert!(tool(&r, name, args).await.unwrap_err().to_string().contains("paused"), "{name}");
    }
    beats(&r, 3).await;
    // Council closes and opens again on the same database: still paused, still nothing new.
    let again = Store::open(&r._root.path().join("council.db")).unwrap();
    assert_eq!(pause::get(&again, &r.project.id).unwrap().unwrap().reason.as_deref(), Some("the user said stop"));
    resume_interrupted(st).await;
    beats(&r, 2).await;
    assert_eq!((launches(), r.threads().len()), (before, threads), "nothing started");
    assert_eq!(r.status(&queued), "queued", "it kept its place");
    assert_eq!(thread(&r, &running).branch, branch);
    assert_eq!(overview(&r, &running)["next"]["who"], "you");
    assert_eq!(overview(&r, &running)["execution"], "stopped");

    let resumed = pause::resume(st, &st.sink(), &r.project.id).await.unwrap();
    assert_eq!(resumed["continued"], json!([thread(&r, &running).number]), "{resumed}");
    assert!(st.store.pending_followups(Some(&r.project.id)).unwrap().is_empty(), "reminders stay cancelled");
    finish(&r, "both to finish", || r.status(&running) == "done" && r.status(&queued) == "done").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_verdict_that_arrives_during_a_pause_is_kept_and_acted_on_after_it() {
    let r = owned(3, 1);
    let id = spawn(&r, "Work", "Do it.", &["a"], json!({})).await;
    let w = next_review(&r, 1).await;
    // The reviewer is a process here, so it is stopped too, and starts again on resuming.
    tool(&r, "pause_project", json!({"reason": "stop"})).await.unwrap();
    answer(&r, &w[0], json!({})).await.unwrap();
    beats(&r, 3).await;
    assert_ne!(r.status(&id), "done", "nothing moves during the pause");
    assert_eq!(r.st().store.items(&id, None).unwrap().iter().filter(|i| i.kind == "review").count(), 1);
    pause::resume(r.st(), &r.st().sink(), &r.project.id).await.unwrap();
    finish(&r, "the work to finish", || r.status(&id) == "done").await;
}

// ---- 8: before and after, and the way there and back --------------------------------------------------

/// The same feature, three areas and one review finding, the older way: a worker for each area, one
/// that puts them together, and a whole review of each. Then with one owner. The same fake worker
/// speed, review time and slots in both. The counts are what the design promises, so they are
/// checked. The times depend on the computer and are only printed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_feature_takes_fewer_workers_reviews_and_handoffs_than_before() {
    #[derive(Debug)]
    struct Run {
        workers: usize,
        launches: usize,
        reviews: usize,
        whole_reviews: usize,
        corrections: usize,
        to_ready: Duration,
        waited_for_review: Duration,
    }
    async fn run(single_owner: bool) -> Run {
        let r = owned(3, 2);
        r.st().settings.write().unwrap().single_owner = single_owner;
        std::fs::write(r.control().join("pace"), "0.4").unwrap();
        let started = Instant::now();
        let areas = ["src/shell.rs", "src/settings.rs", "src/chat.rs"];
        let last = if single_owner {
            spawn(&r, "Quiet mode", &format!("All of it. writes:{}", areas.join(",")), &areas, json!({})).await
        } else {
            let mut ids = vec![];
            for a in areas {
                ids.push(spawn(&r, a, &format!("One area. writes:{a}"), &[a], json!({})).await);
            }
            spawn(&r, "Quiet mode", "Put it together.", &["src/quiet.rs"], json!({"dependencies": ids})).await
        };
        let (mut seen, mut whole, mut failed) = (std::collections::HashMap::new(), 0, false);
        let mut waited = Duration::ZERO;
        while r.status(&last) != "done" {
            for w in waiting(&r) {
                let at = *seen.entry(w.0.id.clone()).or_insert_with(Instant::now);
                if at.elapsed() < Duration::from_millis(500) {
                    continue;
                }
                waited += at.elapsed();
                whole += usize::from(!w.0.task.contains("This is a recheck"));
                let verdict = if w.1 == last && !failed {
                    failed = true;
                    json!({"passed": false, "summary": "Empty input panics", "findings": [finding("Empty input panics")]})
                } else {
                    json!({"resolved": delivery::open_ids(&r.st().store, &w.1).unwrap()})
                };
                answer(&r, &w, verdict).await.unwrap();
            }
            assert!(started.elapsed() < LIMIT, "{:?}", r.summary());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let threads = r.threads();
        Run {
            workers: threads.iter().filter(|t| t.profile != "read_only").count(),
            launches: std::fs::read_to_string(r.control().join("launches.log")).unwrap().lines().count(),
            reviews: threads.iter().filter(|t| t.profile == "read_only").count(),
            whole_reviews: whole,
            corrections: threads.iter().map(|t| r.actions(&t.id).iter().filter(|a| *a == "correct").count()).sum(),
            to_ready: started.elapsed(),
            waited_for_review: waited,
        }
    }
    let (before, after) = (run(false).await, run(true).await);
    eprintln!("before: {before:?}\nafter: {after:?}");
    assert_eq!((before.workers, before.reviews, before.whole_reviews), (4, 5, 5));
    assert_eq!((after.workers, after.reviews, after.whole_reviews), (1, 2, 1));
    assert_eq!((before.corrections, after.corrections), (1, 1), "the same finding in both");
    assert!(after.launches < before.launches && after.waited_for_review < before.waited_for_review);
}

const TABLES: [&str; 9] = ["review_choices", "deliveries", "delivery_log", "review_findings", "review_rounds", "delivery_parts", "delivery_scope", "spawn_requests", "project_pauses"];

/// Everything an older Council reads, as text.
fn dump(db: &Path) -> Vec<String> {
    let c = rusqlite::Connection::open(db).unwrap();
    let mut out = vec![];
    for table in ["projects", "threads", "thread_items", "decisions", "orchestration_policy", "orchestration_tasks", "accounts"] {
        let mut q = c.prepare(&format!("SELECT * FROM {table} ORDER BY 1")).unwrap();
        let n = q.column_count();
        let rows = q.query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join("|"))).unwrap();
        out.extend(rows.map(|r| format!("{table}:{}", r.unwrap())));
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn existing_work_survives_the_upgrade_and_the_way_back() {
    let r = owned(3, 1);
    let st = r.st();
    let db = r._root.path().join("council.db");
    // Work, a decision and a policy from before: nothing of the new tables.
    crate::orchestration::save(&st.store, &json!({"scope": "project", "project_id": r.project.id, "policy": {"max_retries": 2}})).unwrap();
    st.settings.write().unwrap().single_owner = false;
    let old = spawn(&r, "Older", "Do it. [hang]", &["a"], json!({"hold_pr": "the user holds it"})).await;
    until("it to run", LIMIT, || (r.status(&old) == "working").then_some(())).await;
    let ask = st.store.add_decision(&r.project.id, &old, "Claude", "Which colour?", &["Red".into(), "Blue".into()], None).unwrap();
    {
        let c = st.store.conn();
        for t in TABLES {
            c.execute_batch(&format!("PRAGMA foreign_keys=OFF; DROP TABLE {t}; PRAGMA foreign_keys=ON;")).unwrap();
        }
    }
    // On a copy: the running worker goes on writing to the original.
    let copy = r._root.path().join("before-the-upgrade.db");
    st.store.conn().execute("VACUUM INTO ?1", [copy.to_str().unwrap()]).unwrap();
    let before = dump(&copy);
    drop(Store::open(&copy).unwrap());
    drop(Store::open(&db).unwrap());
    assert_eq!(dump(&copy), before, "the upgrade changes no row that was there");
    assert!(!delivery::enrolled(&st.store, &old).unwrap(), "work under way keeps the way it started");
    crate::orchestration::save(&st.store, &json!({"scope": "project", "project_id": r.project.id, "policy": {"max_retries": 2, "review_providers": ["claude"]}})).unwrap();

    // New work after the upgrade, then the setting goes off again while it is in review.
    st.settings.write().unwrap().single_owner = true;
    let new = spawn(&r, "Newer", "Do it.", &["b"], json!({})).await;
    let w = next_review(&r, 1).await;
    answer(&r, &w[0], json!({"passed": false, "summary": "Panics.", "findings": [finding("Empty input panics")]})).await.unwrap();
    st.settings.write().unwrap().single_owner = false;
    assert_eq!(delivery::open_ids(&st.store, &new).unwrap(), ["F1"], "switching off settles no finding");
    let w = next_review(&r, 1).await;
    assert!(answer(&r, &w[0], json!({})).await.is_err());
    answer(&r, &w[0], json!({"resolved": ["F1"]})).await.unwrap();
    until("the newer work", LIMIT, || (r.status(&new) == "done").then_some(())).await;

    // The older worker finishes the older way: no hand-in needed. Its hold and question stand.
    std::fs::write(r.control().join("unhang"), "").unwrap();
    finish(&r, "the older work", || r.status(&old) == "done").await;
    assert_eq!(r.reviewers_of(&old).len(), 1);
    assert_eq!(auto_publish::held(st, &old).as_deref(), Some("the user holds it"));
    assert_eq!(st.store.decision(&ask.id).unwrap().answer, None);

    // An older Council on this database doesn't know the tables. What it reads is whole without them.
    let items = st.store.items(&new, None).unwrap();
    let verdicts: Vec<bool> = items.iter().filter(|i| i.kind == "review").map(|i| i.data.as_ref().unwrap()["passed"] == true).collect();
    assert_eq!(verdicts, [false, true], "every verdict is in the timeline that older versions read");
    assert_eq!(dispatch_policy(&r), json!(["claude"]));
    // It refuses every launch over a policy field it doesn't know, so it may find none.
    let bodies: Vec<String> = st.store.conn().prepare("SELECT body FROM orchestration_policy").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert!(bodies.contains(&r#"{"max_retries":2}"#.to_string()) && !bodies.iter().any(|b| b.contains("review_providers")), "{bodies:?}");
    let read = crate::orchestration::get(&st.store, &json!({"scope": "project", "project_id": r.project.id})).unwrap();
    assert_eq!(read["policy"], json!({"max_retries": 2, "review_providers": ["claude"]}), "and this version shows both as one");
    r.assert_everything_kept();
}

fn dispatch_policy(r: &Rig) -> Value {
    json!(crate::orchestration::dispatch::review_providers(&r.st().store, Some(&r.project.id)).unwrap().unwrap())
}

fn modes(r: &Rig, id: &str) -> Vec<(String, String, bool, String)> {
    r.st().store.items(id, None).unwrap().into_iter().filter(|i| i.kind == "review").filter_map(|i| i.data)
        .map(|d| (d["by_account"].as_str().unwrap_or("").to_string(), d["mode"].as_str().unwrap_or("").to_string(), d["passed"] == true, d["commit"].as_str().unwrap()[..6].to_string())).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn critical_work_is_read_whole_by_two_accounts() {
    let r = owned(2, 2);
    for a in r.reviewers.iter().chain([&r.author]) { cover(&r, a); }
    let rival = spawn(&r, "Rival", "[hang]", &["z"], json!({})).await;
    until("rival", LIMIT, || (r.status(&rival) == "working").then_some(())).await;
    let id = spawn(&r, "Payments", "Do it.", &["a"], json!({"risk": "critical"})).await;
    // One slot: the second whole review waits in the queue when the first one fails.
    let w = next_review(&r, 1).await;
    beats(&r, 2).await;
    answer(&r, &w[0], json!({"passed": false, "summary": "Rounds.", "findings": [finding("Rounds down")]})).await.unwrap();
    let deadline = Instant::now() + LIMIT;
    while r.status(&id) != "done" {
        for w in waiting(&r) { let open = delivery::open_ids(&r.st().store, &id).unwrap(); let _ = answer(&r, &w, json!({"resolved": open})).await; }
        heartbeat::tick(r.st(), &r.st().sink(), now_ms(), false).await;
        assert!(Instant::now() < deadline, "{:?} {:?}", r.summary(), modes(&r, &id));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let m = modes(&r, &id);
    let whole: std::collections::HashSet<_> = m.iter().filter(|m| m.1 == "full").map(|m| m.0.clone()).collect();
    std::fs::write(r.control().join("unhang"), "").unwrap();
    assert_eq!(whole.len(), 2, "done, with these verdicts (account, mode, passed, commit): {m:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn newer_work_of_an_integrated_part_is_not_lost() {
    let r = owned(4, 1);
    let owner = spawn(&r, "Whole", "Build it. [hang] writes:src/core.rs", &["src/core.rs"], json!({})).await;
    let id = tool(&r, "spawn_worker", brief_for(&r, "Icons", "Draw them. writes:src/icons.rs", &["src/icons.rs"], json!({"part_of": owner, "output": "Icons", "why_parallel": "Saves an hour"}))).await.unwrap()["id"].as_str().unwrap().to_string();
    until("handed", LIMIT, || (delivery::part(&r.st().store, &id).unwrap().unwrap().state == "handed").then_some(())).await;
    // What `settle` leaves when the part is at work on something newer (mark_done_if is false).
    let first = head(&r, &id);
    delivery::set_part(&r.st().store, &id, "integrated", Some(&first)).unwrap();
    let wt = thread(&r, &id).worktree_path.unwrap();
    std::fs::write(Path::new(&wt).join("src/icons.rs"), "newer\n").unwrap();
    git::git(Path::new(&wt), &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "-aqm", "newer"]).unwrap();
    as_worker(&r, &id, "ready_for_review", json!({})).await.unwrap();
    beats(&r, 6).await;
    let p = delivery::part(&r.st().store, &id).unwrap().unwrap();
    let told = r.actions(&id);
    std::fs::write(r.control().join("unhang"), "").unwrap();
    assert!(p.sha.as_deref() == Some(&head(&r, &id)) || told.iter().any(|a| a.starts_with("part-")), "nobody hears of it: part {p:?}, status {}, steps {told:?}", r.status(&id));
}

/// The reviewer's own finding: pausing while a resume is still at work was ignored.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_during_a_resume_holds() {
    let r = owned(2, 1);
    let (st, p) = (r.st(), &r.project.id);
    let running = spawn(&r, "Running", "Do it. [hang]", &["a"], json!({})).await;
    until("it to run", LIMIT, || (r.status(&running) == "working").then_some(())).await;
    pause::pause(st, &st.sink(), p, Some("lunch")).await.unwrap();
    // The resume still reads the web sessions when the user pauses again.
    let asked = pause::get(&st.store, p).unwrap().unwrap().since;
    pause::pause(st, &st.sink(), p, None).await.unwrap();
    let ended = pause::go_on(st, &st.sink(), p, asked).await.unwrap();
    assert_eq!((&ended["resumed"], &ended["paused_again"]), (&json!(false), &json!(true)));
    let now = pause::get(&st.store, p).unwrap().expect("still paused");
    assert_eq!((now.reason.as_deref(), &now.body["stopped"]), (Some("lunch"), &json!([running])));
    // The resume has only begun when the user pauses again. It then finishes.
    st.store.conn().execute("UPDATE project_pauses SET body=json_set(body,'$.resuming',1)", []).unwrap();
    assert!(!pause::is(st, p));
    let (since, body): (i64, String) = st.store.conn().query_row("SELECT since,body FROM project_pauses", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    pause::pause(st, &st.sink(), p, Some("the user said stop")).await.unwrap();
    assert!(pause::is(st, p));
    let ended = pause::finish(st, &st.sink(), p, since, &serde_json::from_str(&body).unwrap(), vec![]).await.unwrap();
    assert_eq!(ended["paused_again"], true, "{ended}");
    pause::finish_resumes(st).await;
    let now = pause::get(&st.store, p).unwrap().expect("still paused");
    assert_eq!((now.reason.as_deref(), &now.body["stopped"]), (Some("the user said stop"), &json!([running])));
    assert_eq!(r.status(&running), "stopped");
    std::fs::write(r.control().join("unhang"), "").unwrap();
    assert_eq!(pause::resume(st, &st.sink(), p).await.unwrap()["resumed"], true);
    finish(&r, "it to finish", || r.status(&running) == "done").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_and_a_push_during_a_pause_wait_for_the_resume() {
    let r = owned(3, 1);
    let st = r.st();
    let asking = spawn(&r, "Asking", "Do it. [hang]", &["a"], json!({})).await;
    let checkpoint = spawn(&r, "Pushing", "Do it. [question]", &["b"], json!({})).await;
    until("both to get there", LIMIT, || (r.status(&asking) == "working" && r.status(&checkpoint) == "idle").then_some(())).await;
    let set = |s: &str| st.store.conn().execute("UPDATE threads SET status=?2 WHERE id=?1", [asking.as_str(), s]).unwrap();
    set("waiting_for_you");
    pause::pause(st, &st.sink(), &r.project.id, None).await.unwrap();
    assert_eq!(r.status(&asking), "waiting_for_you", "its question stays open");
    set("working");
    pause::answered(st, &st.sink(), &thread(&r, &asking), "waiting_for_you", "working");
    until("it to stop", LIMIT, || (r.status(&asking) == "stopped").then_some(())).await;

    let wt = thread(&r, &checkpoint).worktree_path.unwrap();
    git::git(Path::new(&wt), &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "late"]).unwrap();
    let late = head(&r, &checkpoint);
    as_worker(&r, &checkpoint, "ready_for_review", json!({})).await.unwrap();
    beats(&r, 4).await;
    assert!(r.reviewers_of(&checkpoint).is_empty(), "{:?}", r.summary());
    assert_eq!(head(&r, &checkpoint), late);
    std::fs::write(r.control().join("unhang"), "").unwrap();
    pause::resume(st, &st.sink(), &r.project.id).await.unwrap();
    // The other worker finishes too, and its review may come first.
    let deadline = Instant::now() + LIMIT;
    let review = loop {
        if let Some(w) = waiting(&r).into_iter().find(|w| w.1 == checkpoint) {
            break w;
        }
        assert!(Instant::now() < deadline, "no review: {:?}", r.summary());
        heartbeat::tick(st, &st.sink(), now_ms(), false).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(review.2, late, "the late commit is what gets reviewed");
    finish(&r, "both", || r.status(&asking) == "done" && r.status(&checkpoint) == "done").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_automatic_review_meets_the_exclusion_when_it_is_started_again() {
    let r = owned(3, 1);
    let id = spawn(&r, "Work", "Do it.", &["a"], json!({})).await;
    let w = next_review(&r, 1).await;
    // Without evidence for routing, Council's own reviewers start without task facts.
    save_facts(r.st(), &w[0].0.id, &json!({}));
    let launch = |id: &str, a: &crate::backends::Account| crate::orchestration::launch(&r.st().store, &r.st().settings(), a, Some(&r.project.id), Some(id), None, None);
    launch(&w[0].0.id, &r.reviewers[0]).unwrap();
    only(&r, &["codex"]);
    let why = launch(&w[0].0.id, &r.reviewers[0]).err().expect("excluded").to_string();
    assert!(why.contains("review policy"), "{why}");
    launch(&id, &r.author).expect("the author isn't a reviewer");
    r.st().store.conn().execute("DELETE FROM review_rounds", []).unwrap();
    assert!(launch(&w[0].0.id, &r.reviewers[0]).is_err(), "nor by its origin alone");
    std::fs::write(&w[0].3, "").unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_request_finds_the_worker_that_a_restart_stopped() {
    let r = owned(3, 1);
    let args = brief_for(&r, "Once", "[hang]", &["a"], json!({}));
    let first = tool(&r, "spawn_worker", args.clone()).await.unwrap()["id"].as_str().unwrap().to_string();
    until("it to run", LIMIT, || (r.status(&first) == "working").then_some(())).await;
    // Its process ends with Council, and startup marks what was running (state.rs, lib.rs).
    stop(r.st(), &first).await.unwrap();
    until("it to end", LIMIT, || (r.status(&first) == "stopped").then_some(())).await;
    r.st().store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&first]).unwrap();
    assert_eq!(r.st().store.mark_threads_interrupted().unwrap(), [first.clone()]);
    delivery::restarted(&r.st().store);
    let again = tool(&r, "spawn_worker", args).await.unwrap();
    std::fs::write(r.control().join("unhang"), "").unwrap();
    assert_eq!(again["id"], json!(first), "a second worker: {:?}", r.summary());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_owner_is_not_finished_with_a_part_still_open() {
    let r = owned(4, 1);
    let owner = spawn(&r, "Whole", "Build it. writes:src/core.rs", &["src/core.rs"], json!({})).await;
    let w = next_review(&r, 1).await;
    let part = tool(&r, "spawn_worker", brief_for(&r, "Icons", "Draw them. [hang] writes:src/icons.rs", &["src/icons.rs"], json!({"part_of": owner, "output": "Icons", "why_parallel": "Saves an hour"}))).await.unwrap()["id"].as_str().unwrap().to_string();
    until("the part to run", LIMIT, || (r.status(&part) == "working").then_some(())).await;
    answer(&r, &w[0], json!({})).await.unwrap();
    beats(&r, 10).await;
    let (status, p, o) = (r.status(&owner), delivery::part(&r.st().store, &part).unwrap().unwrap(), overview(&r, &owner));
    std::fs::write(r.control().join("unhang"), "").unwrap();
    assert_ne!(status, "done", "part {p:?}; publication {} next {}", o["publication"], o["next"]);
    assert_eq!((&o["publication"], &o["assignment"]), (&json!("not eligible yet"), &json!("open")));
    finish(&r, "the whole", || r.status(&owner) == "done" && r.status(&part) == "done").await;
    assert_eq!(delivery::part(&r.st().store, &part).unwrap().unwrap().state, "integrated");
}

/// 300 open rows of finished workers, then a dozen queued workers. The computer's limit holds
/// while they drain, and nothing starts on an account without usage.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn limits_hold_when_a_full_queue_opens() {
    let r = owned(2, 0);
    let st = r.st();
    let mut ids = vec![];
    for i in 0..12 {
        let f = format!("src/f{i}");
        ids.push(spawn(&r, &format!("Work{i}"), "Do it. [hang]", &[&f], json!({})).await);
    }
    let from: String = st.store.conn().query_row("SELECT id FROM optimization_work_queue WHERE phase='queued' LIMIT 1", [], |r| r.get(0)).unwrap();
    for i in 0..300 {
        let t = st.store.insert_thread(&r.project.id, &format!("Old{i}"), "x", "claude", &r.author.id, None, "read_only", "user", "worker", true).unwrap();
        let c = st.store.conn();
        c.execute("UPDATE threads SET status='done',cloud_phase='sent',session_id=?1 WHERE id=?1", [&t.id]).unwrap();
        c.execute("INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts) SELECT project,?1,json_set(definition,'$.id',?1),1,'running',1 FROM optimization_work_queue WHERE id=?2", [&t.id, &from]).unwrap();
    }
    let running = || ids.iter().filter(|id| matches!(r.status(id).as_str(), "starting" | "working")).count();
    let queued = || ids.iter().filter(|id| r.status(id) == "queued").count();
    beats(&r, 3).await;
    assert_eq!((running(), queued()), (2, 10));
    // No usage left: a freed slot starts nobody.
    let now = now_ms();
    let row = json!({"account_id": r.author.id, "provider": "claude", "remaining_pct": 0, "reset_at_ms": now + 3_600_000, "observed_at_ms": now, "source": "fixture"});
    st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", rusqlite::params![r.author.id, row.to_string()]).unwrap();
    st.settings.write().unwrap().max_workers = 5;
    beats(&r, 3).await;
    assert_eq!((running(), queued()), (2, 10));
    st.store.conn().execute("DELETE FROM orchestration_usage", []).unwrap();
    beats(&r, 9).await;
    // More slots and usage again: the project's own limit holds the rest.
    assert_eq!(running(), 3);
    std::fs::write(r.control().join("unhang"), "").unwrap();
}

/// A reviewer with Council's tools is told once what its failure lacks. The second one counts as it is,
/// and so does the first when the turn ends without another.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_local_failure_is_never_lost_over_its_form() {
    for again in [true, false] {
        let r = owned(3, 1);
        let id = spawn(&r, "Parser", "Parse it", &["a"], json!({})).await;
        let w = next_review(&r, 1).await;
        let bare = json!({"passed": false, "summary": "Empty input panics"});
        assert!(answer(&r, &w[0], bare.clone()).await.unwrap_err().to_string().contains("at least one finding"));
        assert!(delivery::open_ids(&r.st().store, &id).unwrap().is_empty());
        if again {
            // It goes on, and a pass without evidence is no way out.
            let empty = json!({"passed": true, "checked": []});
            assert!(answer(&r, &w[0], empty).await.unwrap_err().to_string().contains("what was checked"));
            answer(&r, &w[0], bare).await.unwrap();
        } else {
            std::fs::write(&w[0].3, "").unwrap();
        }
        until("the finding", LIMIT, || (!delivery::findings(&r.st().store, &id).unwrap().is_empty()).then_some(())).await;
        let f = delivery::findings(&r.st().store, &id).unwrap();
        assert_eq!((f.len(), f[0].problem.as_str()), (1, "Empty input panics"));
        until("the correction", LIMIT, || r.actions(&id).iter().any(|a| a == "correct").then_some(())).await;
    }
}

// ---- findings that come late ----------------------------------------------------------------------

/// Another reviewer of this work, which the coordinator started by itself.
fn second_look(r: &Rig, id: &str) -> Thread {
    let st = r.st();
    let account = &r.reviewers[1];
    let t = st.store.create_thread(&r.project.id, "Second look", "x", account.kind.as_str(), &account.id, None, "read_only", "coordinator").unwrap();
    st.store.set_thread_status(&t.id, "idle", None).unwrap();
    save_facts(st, &t.id, &json!({"task_kind": "review", "review_of": id}));
    st.store.thread(&t.id).unwrap()
}

async fn fails(r: &Rig, by: &Thread, id: &str, sha: &str, problem: &str) {
    as_worker(r, &by.id, "record_review", json!({"id": id, "expected_sha": sha, "passed": false, "summary": problem, "findings": [finding(problem)]})).await.unwrap();
}

fn told(r: &Rig, id: &str, what: &str) -> Vec<String> {
    r.st().store.items(id, None).unwrap().into_iter().filter(|i| i.kind == "user" && i.text.contains(what)).map(|i| i.text).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finding_after_the_correction_reaches_the_owner_once() {
    for single_owner in [true, false] {
        let r = owned(3, 2);
        r.st().settings.write().unwrap().single_owner = single_owner;
        let id = spawn(&r, "Export", "Do it.", &["a"], json!({})).await;
        let w = next_review(&r, 1).await;
        let second = second_look(&r, &id);
        // The correction takes a while, so the other failure still meets the same commit.
        std::fs::write(r.control().join("pace"), "1.5").unwrap();
        answer(&r, &w[0], json!({"passed": false, "summary": "Empty input panics", "findings": [finding("Empty input panics")]})).await.unwrap();
        until("the correction to be at work", LIMIT, || (autopilot::completed_at(r.st(), &id, &w[0].2, "correct").is_some() && r.status(&id) == "working").then_some(())).await;
        fails(&r, &second, &id, &w[0].2, "The file handle leaks").await;
        std::fs::remove_file(r.control().join("pace")).unwrap();

        let next = next_review(&r, 1).await;
        let sent = told(&r, &id, "The file handle leaks");
        assert_eq!(sent.len(), 1, "one owner {single_owner}: {sent:?}");
        assert!(sent[0].starts_with("Another independent review") && !sent[0].contains("Empty input panics"), "{}", sent[0]);
        let steps = r.actions(&id);
        assert_eq!((steps.iter().filter(|a| *a == "correct").count(), steps.iter().filter(|a| a.starts_with("correct:")).count()), (1, 1), "{steps:?}");
        // Council was cut off right after the message was stored: the next start sends no second one.
        r.st().store.conn().execute("UPDATE autopilot_actions SET completed=0,created_at=1 WHERE thread_id=?1 AND action LIKE 'correct:%'", [&id]).unwrap();
        corrections::send_late(r.st(), &r.st().sink(), &thread(&r, &id), &next[0].2, true).await.unwrap();
        assert_eq!(told(&r, &id, "The file handle leaks").len(), 1);
        assert!(corrections::late(r.st(), &thread(&r, &id), &next[0].2, true).unwrap().is_empty());

        answer(&r, &next[0], if single_owner { json!({"resolved": ["F1", "F2"]}) } else { json!({}) }).await.unwrap();
        finish(&r, "the work to be done", || r.status(&id) == "done").await;
        if single_owner {
            let m = &overview(&r, &id)["metrics"];
            assert_eq!((&m["correction_rounds"], &m["reviews"]), (&json!(1), &json!(2)), "{m}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failure_of_finished_work_is_somebodys_to_decide() {
    for single_owner in [true, false] {
        let r = owned(3, 2);
        r.st().settings.write().unwrap().single_owner = single_owner;
        let id = spawn(&r, "Export", "Do it.", &["a"], json!({})).await;
        let w = next_review(&r, 1).await;
        let second = second_look(&r, &id);
        answer(&r, &w[0], json!({})).await.unwrap();
        finish(&r, "the work to be done", || r.status(&id) == "done").await;
        let said = || r.st().store.items(&id, None).unwrap().into_iter().filter(|i| i.text.contains("after the work was done")).count();
        // It arrives during a pause, and nobody hears of it before the project goes on.
        pause::pause(r.st(), &r.st().sink(), &r.project.id, None).await.unwrap();
        fails(&r, &second, &id, &w[0].2, "The file handle leaks").await;
        beats(&r, 2).await;
        assert_eq!(said(), 0);
        pause::resume(r.st(), &r.st().sink(), &r.project.id).await.unwrap();
        beats(&r, 3).await;
        assert_eq!(said(), 1, "one owner {single_owner}: {:?}", r.actions(&id));
        // An exit before its step was finished repeats nothing.
        r.st().store.conn().execute("UPDATE autopilot_actions SET completed=0 WHERE action LIKE 'failed-after-done:%'", []).unwrap();
        beats(&r, 2).await;
        assert_eq!((said(), r.status(&id).as_str()), (1, "done"));
        if single_owner {
            assert_eq!(overview(&r, &id)["next"]["who"], "coordinator", "{}", overview(&r, &id));
        }
    }
}

// ---- what uses up the corrections ------------------------------------------------------------------

/// Take the base branch in and hand that in, as an owner does that has nothing else to correct.
async fn takes_in_main(r: &Rig, id: &str) -> String {
    let repo = PathBuf::from(r.project.repo_path.as_deref().unwrap());
    let who = ["-c", "user.name=F", "-c", "user.email=f@example.invalid"];
    git::git(&repo, &[&who[..], &["commit", "--allow-empty", "-qm", "main moves"]].concat()).unwrap();
    let wt = PathBuf::from(thread(r, id).worktree_path.unwrap());
    git::git(&wt, &[&who[..], &["merge", "-q", "--no-ff", "--no-edit", "main"]].concat()).unwrap();
    // Council may look before that is handed in, and then asks the worker, which commits nothing ("[steady]").
    beats(r, 2).await;
    let new = head(r, id);
    delivery::mark_ready(&r.st().store, &thread(r, id), &new, "the test").unwrap();
    new
}

/// The `n`th correction is over and committed nothing ("[steady]"): Council has finished sending it, its turn has
/// answered, and nothing is left in the worktree.
async fn corrected(r: &Rig, id: &str, n: usize) {
    until("the correction's turn", LIMIT, || {
        let sent = autopilot::history(r.st(), id).unwrap().iter().filter(|c| c.action == "correct" && c.completed).count();
        let answered = r.st().store.items(id, None).unwrap().iter().filter(|i| i.kind == "assistant" && i.text.contains("I see nothing to change")).count();
        let clean = || !git::has_uncommitted_work(&PathBuf::from(thread(r, id).worktree_path.unwrap())).unwrap();
        (sent == n && answered == n && told(r, id, "An independent review of your commit").len() == n && r.status(id) == "idle" && clean()).then_some(())
    }).await;
}

/// The next review of this commit or a newer one than `old`.
async fn review_after(r: &Rig, old: &str) -> (Thread, String, String, PathBuf) {
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(w) = waiting(r).into_iter().find(|w| w.2 != old) {
            return w;
        }
        heartbeat::tick(r.st(), &r.st().sink(), now_ms(), false).await;
        assert!(Instant::now() < deadline, "no review: {:?}", r.summary());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

fn causes(r: &Rig, id: &str) -> Vec<&'static str> {
    autopilot::history(r.st(), id).unwrap().iter().filter(|c| c.action == "correct").map(|c| corrections::Cause::of(c).word()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_reported_findings_use_up_the_corrections() {
    let r = owned(3, 1);
    // Retries are for crashes: more of them give no more corrections.
    let id = spawn(&r, "Export", "Do it.", &["a"], json!({"max_retries": 5})).await;
    let missed = |p: &str| { let mut f = finding(p); f["kind"] = json!("missed"); f };
    let mut w = review_after(&r, "").await;
    answer(&r, &w, json!({"passed": false, "summary": "no", "findings": [finding("Empty input panics")]})).await.unwrap();
    w = review_after(&r, &w.2).await;
    answer(&r, &w, json!({"passed": false, "summary": "no", "resolved": ["F1"], "findings": [missed("It crashes on start")]})).await.unwrap();
    w = review_after(&r, &w.2).await;
    answer(&r, &w, json!({"passed": false, "summary": "no", "resolved": ["F2"], "findings": [missed("The export is empty")]})).await.unwrap();
    w = review_after(&r, &w.2).await;
    assert_eq!(causes(&r, &id), ["finding", "missed", "missed"]);
    // What it was told and didn't fix is a reported finding, whatever it was at first.
    answer(&r, &w, json!({"passed": false, "summary": "no", "still_open": ["F3"]})).await.unwrap();
    w = review_after(&r, &w.2).await;
    assert_eq!(causes(&r, &id), ["finding", "missed", "missed", "finding"]);
    answer(&r, &w, json!({"passed": false, "summary": "no", "still_open": ["F3"]})).await.unwrap();
    until("the escalation", LIMIT, || r.actions(&id).contains(&"escalate".to_string()).then_some(())).await;
    beats(&r, 2).await;
    assert_eq!(causes(&r, &id).len(), 4, "the limit stays two: {:?}", r.actions(&id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commit_that_only_takes_in_main_uses_up_no_correction() {
    let r = owned(3, 1);
    let id = spawn(&r, "Export", "Do it. [steady]", &["a"], json!({})).await;
    let mut w = review_after(&r, "").await;
    for n in 0..3 {
        let old = w.2.clone();
        answer(&r, &w, if n == 0 { json!({"passed": false, "summary": "no", "findings": [finding("Empty input panics")]}) } else { json!({"passed": false, "summary": "no", "still_open": ["F1"]}) }).await.unwrap();
        // Its correction commits nothing.
        corrected(&r, &id, n + 1).await;
        let new = takes_in_main(&r, &id).await;
        assert!(corrections::cause(r.st(), &thread(&r, &id), &new).await.unwrap() == corrections::Cause::Base);
        w = review_after(&r, &old).await;
        assert_eq!(w.2, new);
    }
    assert_eq!(causes(&r, &id), ["finding", "base", "base"]);
    // A commit of its own among them is a correction.
    let wt = PathBuf::from(thread(&r, &id).worktree_path.unwrap());
    git::git(&wt, &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "a fix"]).unwrap();
    let new = head(&r, &id);
    assert_eq!(corrections::cause(r.st(), &thread(&r, &id), &new).await.unwrap(), corrections::Cause::Finding);
    for w in waiting(&r) { std::fs::write(&w.3, "").unwrap(); }
}

/// Council exits while it sends a correction, before or after it wrote down what it is for. The pass that
/// takes it over sends it for the same reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cut_off_correction_keeps_its_cause() {
    let cut = |r: &Rig, id: &str, sha: &str, detail: Option<&str>| {
        r.st().store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,'correct',?3,?4,0)",
            rusqlite::params![id, sha, detail, now_ms() - 6 * 60_000]).unwrap();
    };
    for detail in [Some("missed: F2"), None] {
        let r = owned(3, 1);
        let id = spawn(&r, "Export", "Do it.", &["a"], json!({})).await;
        let mut missed = finding("It crashes on start");
        missed["kind"] = json!("missed");
        let mut w = review_after(&r, "").await;
        answer(&r, &w, json!({"passed": false, "summary": "no", "findings": [finding("Empty input panics")]})).await.unwrap();
        w = review_after(&r, &w.2).await;
        cut(&r, &id, &w.2, detail);
        answer(&r, &w, json!({"passed": false, "summary": "no", "resolved": ["F1"], "findings": [missed]})).await.unwrap();
        w = review_after(&r, &w.2).await;
        let c = causes(&r, &id);
        std::fs::write(&w.3, "").unwrap();
        assert_eq!(c, ["finding", "missed"], "{detail:?}");
    }
    for detail in [Some("base: F1"), None] {
        let r = owned(3, 1);
        let id = spawn(&r, "Export", "Do it. [steady]", &["a"], json!({})).await;
        let w = review_after(&r, "").await;
        answer(&r, &w, json!({"passed": false, "summary": "no", "findings": [finding("Empty input panics")]})).await.unwrap();
        corrected(&r, &id, 1).await;
        let new = takes_in_main(&r, &id).await;
        let w = review_after(&r, &w.2).await;
        cut(&r, &id, &new, detail);
        answer(&r, &w, json!({"passed": false, "summary": "no", "still_open": ["F1"]})).await.unwrap();
        corrected(&r, &id, 2).await;
        assert_eq!(causes(&r, &id), ["finding", "base"], "{detail:?}");
        for w in waiting(&r) { std::fs::write(&w.3, "").unwrap(); }
    }
}

/// Work that isn't enrolled gets everything that its reviews found in one correction as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_correction_waits_for_the_other_review_without_one_owner() {
    let r = owned(3, 2);
    r.st().settings.write().unwrap().single_owner = false;
    let id = spawn(&r, "Export", "Do it.", &["a"], json!({})).await;
    assert!(!delivery::enrolled(&r.st().store, &id).unwrap());
    let w = next_review(&r, 1).await;
    let second = second_look(&r, &id);
    r.st().store.set_thread_status(&second.id, "working", None).unwrap();
    answer(&r, &w[0], json!({"passed": false, "summary": "Empty input panics"})).await.unwrap();
    beats(&r, 3).await;
    assert!(causes(&r, &id).is_empty(), "{:?}", r.actions(&id));
    fails(&r, &second, &id, &w[0].2, "The file handle leaks").await;
    r.st().store.set_thread_status(&second.id, "idle", None).unwrap();
    let next = review_after(&r, &w[0].2).await;
    let sent = told(&r, &id, "An independent review of your commit");
    assert!(sent.len() == 1 && sent[0].contains("Empty input panics") && sent[0].contains("The file handle leaks"), "{sent:?}");
    std::fs::write(&next.3, "").unwrap();
}
