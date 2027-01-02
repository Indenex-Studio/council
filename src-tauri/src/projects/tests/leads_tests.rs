//! Local leads (projects::leads): what a lead can and can't do, and a whole deliverable from the
//! coordinator's request to the lead's report. The lead is a real process with a scripted CLI, and
//! the cloud is the stand-in for Claude and GitHub.
use super::cloud_autopilot_tests::*;
use super::*;
use crate::mcp::{tools, Grant, Owner};
use crate::projects::{autopilot, claude_cloud, delivery, leads, web_watch};
use std::fs;

struct Rig {
    d: tempfile::TempDir,
    st: Arc<AppState>,
    sink: Sink,
    project: Project,
}

fn rig() -> Rig {
    use std::os::unix::fs::PermissionsExt;
    let (d, mut st, sink, p) = web_fixture();
    Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
    let mut config = project_input(&p);
    config.worker_tools.codex_cloud_env = "frozen".into();
    let seat = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Claude).unwrap().id;
    config.coordinator_backend = Some("claude".into());
    config.coordinator_account_id = Some(seat.clone());
    let project = update_project(&st, &p.id, config).unwrap();
    let cloud = d.path().join("fake");
    let cli = d.path().join("cli");
    fs::write(&cli, format!("#!/bin/sh\ncase \" $* \" in *\" --input-format \"*) exec python3 -B {} {} \"$@\";; esac\nexec {} \"$@\"\n",
        fake("fake_lead.py"), d.path().display(), cloud.display())).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(d.path().join("comparison"), "ahead").unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.claude_path = cli.display().to_string();
        s.codex_path = cloud.display().to_string();
        s.notifications = false;
        s.local_leads = true;
        s.cloud_first = true;
        s.autonomous_handoffs = true;
        s.codex_reviews_here = false;
        // As the user runs Council. A lead stays read-only all the same.
        s.auto_approve = "all".into();
    }
    st.store.create_thread_kind(&project.id, "Coordinator", "-", "claude", &seat, None, "read_only", "user", "coordinator").unwrap();
    autopilot::sync_enabled(&st);
    super::super::start_supervisor(st.clone());
    Rig { d, st, sink, project }
}

impl Rig {
    fn grant(&self, owner: Owner, thread: &str) -> Grant {
        Grant { owner, project_id: self.project.id.clone(), thread_id: thread.into() }
    }

    async fn call(&self, owner: Owner, thread: &str, tool: &str, args: serde_json::Value) -> Result<serde_json::Value> {
        let said = tools::call(&self.st, &self.grant(owner, thread), tool, &args).await?;
        Ok(serde_json::from_str(&said).unwrap_or(serde_json::Value::String(said)))
    }

    async fn refused(&self, owner: Owner, thread: &str, tool: &str, args: serde_json::Value, why: &str) {
        let e = format!("{:#}", self.call(owner, thread, tool, args).await.unwrap_err());
        assert!(e.contains(why), "{tool}: {e}");
    }

    async fn lead(&self, extra: serde_json::Value) -> Thread {
        let mut args = json!({"title": "Lead the export", "task": "Get the export button built.", "backend": "claude", "lead": true});
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let row = self.call(Owner::Coordinator, "planner", "spawn_worker", args).await.unwrap();
        assert_eq!(row["placement"], "local: requested", "cloud first doesn't move a lead");
        self.idle(row["id"].as_str().unwrap()).await
    }

    async fn idle(&self, id: &str) -> Thread {
        wait_status(&self.st, id, &["idle"]).await;
        self.st.store.thread(id).unwrap()
    }

    /// The cloud worker that owns the lead's deliverable.
    async fn owner(&self, lead: &str) -> Thread {
        let row = self.call(Owner::Lead, lead, "spawn_worker", owner_args()).await.unwrap();
        self.st.store.thread(row["id"].as_str().unwrap()).unwrap()
    }

    fn heard(&self, text: &str) -> usize {
        fs::read_to_string(self.d.path().join("heard")).unwrap_or_default().lines().filter(|l| l.contains(text)).count()
    }

    fn notes(&self, text: &str) -> usize {
        self.st.store.conn().query_row("SELECT count(*) FROM coordinator_notes WHERE project_id=?1 AND instr(text,?2)>0", [&self.project.id, text], |r| r.get(0)).unwrap()
    }

    /// Ends of turns that the coordinator still has to hear of.
    fn news(&self, t: &Thread) -> usize {
        self.st.store.conn().query_row("SELECT count(*) FROM optimization_notice WHERE worker=?1 AND current=1 AND status='idle'", [&t.id], |r| r.get(0)).unwrap()
    }

    async fn asks(&self, t: &Thread, turn: i64, question: &str) {
        fs::write(self.d.path().join("report"), format!("Council-Report: {} {turn} waiting: {question}", t.id)).unwrap();
        minutes_pass(&self.st, t, 3);
        autopilot::advance(&self.st, &self.sink, &t.id).await;
    }
}

fn owner_args() -> serde_json::Value {
    json!({"title": "Export button", "task": "Do the thing: add the export button.", "request_id": "owner", "backend": "claude", "files": ["src/export"]})
}

#[test]
fn a_lead_has_only_the_tools_it_needs() {
    let names = |o: Owner| tools::list(o).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<std::collections::BTreeSet<_>>();
    let lead = names(Owner::Lead);
    let want = ["github_actions_logs", "github_actions_runs", "github_branch_head", "github_compare", "github_file_at_commit", "github_pr_checks", "github_pr_view",
        "list_files", "list_workers", "message_worker", "read_file", "read_knowledge", "read_worker", "search_knowledge", "spawn_worker"];
    assert_eq!(lead.iter().map(String::as_str).collect::<Vec<_>>(), want);
    let spawn = tools::list(Owner::Lead).into_iter().find(|t| t["name"] == "spawn_worker").unwrap();
    for never in ["cloud", "device", "permission_profile", "hold_pr", "review_of", "part_of", "account", "model", "issue", "lead", "start_from_branch"] {
        assert!(spawn["inputSchema"]["properties"].get(never).is_none(), "{never}");
    }
    assert_eq!(spawn["inputSchema"]["properties"]["visual"]["enum"], json!([false]), "it can only say that work isn't graphical");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lead_is_refused_everything_else() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    let owner = r.owner(&lead.id).await;
    let mut other = vec![];
    for o in [Owner::Coordinator, Owner::Reviewer, Owner::Worker] {
        other.extend(tools::list(o).iter().map(|t| t["name"].as_str().unwrap().to_string()));
    }
    let mine: Vec<String> = tools::list(Owner::Lead).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    other.retain(|n| !mine.contains(n));
    for must in ["ready_for_review", "record_review", "settle_part", "open_pr", "hold_pr", "mark_worker_done", "verify", "expand_files", "record_evidence", "restart_worker", "stop_worker"] {
        assert!(other.iter().any(|n| n == must), "{must}");
    }
    for name in other {
        r.refused(Owner::Lead, &lead.id, &name, json!({"id": owner.id}), "isn't available to this session").await;
    }
    let mut args = owner_args();
    args["cloud"] = json!(false);
    r.refused(Owner::Lead, &lead.id, "spawn_worker", args, "Unknown spawn_worker field cloud").await;
    // A worker that isn't its own can't be read or messaged, and it doesn't see it.
    let foreign = r.st.store.create_thread(&r.project.id, "Other", "-", "claude", "a", None, "edit_in_worktree", "coordinator").unwrap();
    for tool in ["read_worker", "message_worker"] {
        r.refused(Owner::Lead, &lead.id, tool, json!({"id": foreign.number.to_string(), "text": "x"}), "isn't one of your workers").await;
        r.refused(Owner::Lead, &lead.id, tool, json!({"id": lead.id, "text": "x"}), "isn't one of your workers").await;
    }
    let seen = r.call(Owner::Lead, &lead.id, "list_workers", json!({})).await.unwrap();
    assert_eq!(seen["workers"].as_array().unwrap().iter().map(|w| &w["id"]).collect::<Vec<_>>(), [&json!(owner.id)]);
    // The grant alone isn't enough: the thread has to be a lead.
    r.refused(Owner::Lead, &foreign.id, "spawn_worker", owner_args(), "Only a lead can do this").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lead_starts_only_when_allowed_and_only_as_a_reader() {
    let r = rig();
    let args = json!({"title": "Lead", "task": "Lead it", "backend": "claude", "lead": true});
    for (key, value) in [("cloud", json!(true)), ("files", json!(["src"])), ("permission_profile", json!("edit_and_push")), ("device", json!("this")), ("visual", json!(true)), ("review_of", json!("x")), ("part_of", json!("x"))] {
        let mut bad = args.clone();
        bad[key] = value;
        r.refused(Owner::Coordinator, "planner", "spawn_worker", bad, &format!("Leave out {key} for a lead")).await;
    }
    r.st.settings.write().unwrap().single_owner = false;
    r.refused(Owner::Coordinator, "planner", "spawn_worker", args.clone(), "One worker owns each deliverable").await;
    {
        let mut s = r.st.settings.write().unwrap();
        s.single_owner = true;
        s.autonomous_handoffs = false;
    }
    r.refused(Owner::Coordinator, "planner", "spawn_worker", args.clone(), "A lead needs Handoffs").await;
    {
        let mut s = r.st.settings.write().unwrap();
        s.autonomous_handoffs = true;
        s.local_leads = false;
    }
    r.refused(Owner::Coordinator, "planner", "spawn_worker", args, "Local leads are off").await;
    assert!(r.st.store.threads(Some(&r.project.id)).unwrap().iter().all(|t| t.kind != "worker"), "nothing was started");
    assert!(!coordinator::prompt(&r.st, &r.project, "coordinator").contains("lead=true"));
    r.st.settings.write().unwrap().local_leads = true;
    r.st.settings.write().unwrap().autonomous_handoffs = false;
    assert!(!coordinator::prompt(&r.st, &r.project, "coordinator").contains("lead=true"), "a lead couldn't start");
    r.st.settings.write().unwrap().autonomous_handoffs = true;
    assert!(coordinator::prompt(&r.st, &r.project, "coordinator").contains("lead=true"));

    // Everything (auto_approve = "all") approves a worker's requests, but never a lead's.
    fs::write(r.d.path().join("tries"), "git push origin main").unwrap();
    let lead = r.lead(json!({})).await;
    assert_eq!(fs::read_to_string(r.d.path().join("answered")).unwrap().trim(), "\"deny\"");
    assert_eq!((lead.profile.as_str(), lead.cloud), ("read_only", false));
    assert!(!delivery::enrolled(&r.st.store, &lead.id).unwrap(), "a lead owns nothing");
    let cli: Vec<String> = serde_json::from_str(fs::read_to_string(r.d.path().join("lead-args")).unwrap().lines().next().unwrap()).unwrap();
    let after = |flag: &str| cli[cli.iter().position(|a| a == flag).unwrap() + 1].clone();
    assert!(after("--disallowedTools").contains("Edit,Write"));
    assert!(after("--append-system-prompt").contains("You are a lead in Council") && !after("--append-system-prompt").contains("record_review"));
}

#[tokio::test(flavor = "multi_thread")]
async fn its_first_cloud_worker_owns_the_work_and_further_ones_are_parts() {
    let r = rig();
    let lead = r.lead(json!({"issue": 7})).await;
    assert_eq!(lead.issue, None, "the owner gets the issue");
    r.refused(Owner::Lead, &lead.id, "spawn_worker", json!({"title": "A", "task": "Do the thing"}), "`request_id` is required").await;
    let mut early = owner_args();
    early["output"] = json!("A part");
    r.refused(Owner::Lead, &lead.id, "spawn_worker", early, "owns the whole deliverable").await;

    // Two starts at once: one owner, and the other has to be a part.
    let mut second = owner_args();
    second["request_id"] = json!("docs");
    let (a, b) = tokio::join!(r.call(Owner::Lead, &lead.id, "spawn_worker", owner_args()), r.call(Owner::Lead, &lead.id, "spawn_worker", second));
    assert!(a.is_ok() != b.is_ok(), "{a:?} {b:?}");
    let (row, e) = if let Ok(row) = a { (row, b.unwrap_err()) } else { (b.unwrap(), a.unwrap_err()) };
    assert!(format!("{e:#}").contains("A part needs `output`"), "{e:#}");
    let owner = r.st.store.thread(row["id"].as_str().unwrap()).unwrap();
    assert_eq!((owner.cloud, owner.profile.as_str(), owner.issue), (true, "edit_in_worktree", Some(7)));
    assert!(delivery::enrolled(&r.st.store, &owner.id).unwrap());
    assert_eq!(delivery::overview_of(&r.st, &owner, crate::store::now_ms()).unwrap()["led_by"], lead.number);

    let part = json!({"title": "Docs", "task": "Do the thing: write the docs.", "request_id": "guide", "backend": "claude", "files": ["docs/export.md"], "output": "The export docs", "why_parallel": "They don't wait for the code"});
    let one = r.call(Owner::Lead, &lead.id, "spawn_worker", part.clone()).await.unwrap();
    let again = r.call(Owner::Lead, &lead.id, "spawn_worker", part).await.unwrap();
    assert_eq!((&again["id"], &again["existing"]), (&one["id"], &json!(true)), "a repeated request finds the same worker");
    let p = delivery::part(&r.st.store, one["id"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(p.owner_id, owner.id);
    assert_eq!(leads::led(&r.st.store, &lead.id).unwrap().len(), 2);

    // Its message is marked as its own, and nobody takes it for the user's.
    r.call(Owner::Lead, &lead.id, "message_worker", json!({"id": owner.id, "text": "Use CSV."})).await.unwrap();
    assert!(fs::read_to_string(r.d.path().join("followups")).unwrap().contains("[Lead]: Use CSV."));
    assert_eq!(r.notes("The user wrote to"), 0);

    // A paused project starts and sends nothing, for a lead either.
    super::super::pause::pause(&r.st, &r.sink, &r.project.id, None).await.unwrap();
    r.refused(Owner::Lead, &lead.id, "message_worker", json!({"id": owner.id, "text": "x"}), "paused").await;
    r.refused(Owner::Lead, &lead.id, "spawn_worker", owner_args(), "paused").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn council_waits_for_the_lead_and_brings_it_questions_and_the_result() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    let owner = r.owner(&lead.id).await;
    let wake = |text: &'static str| super::super::send(r.st.clone(), r.sink.clone(), &lead.id, text, "Council");

    // A turn that ends only to wait is no news. One that says it needs something is.
    wake("Go on").await.unwrap();
    eventually("the turn", || r.heard("Go on") == 1).await;
    r.idle(&lead.id).await;
    assert_eq!(r.news(&lead), 0);
    fs::write(r.d.path().join("says"), "Started.\nFOR_COORDINATOR: which format does the user want?").unwrap();
    wake("Go on again").await.unwrap();
    eventually("the note", || r.notes("which format does the user want?") == 1).await;
    fs::remove_file(r.d.path().join("says")).unwrap();

    // The question goes to the lead alone. Unanswered, the end of its turn is news.
    r.asks(&owner, 0, "CSV or JSON?").await;
    eventually("the question", || r.heard("CSV or JSON?") == 1).await;
    assert_eq!(r.notes("CSV or JSON?"), 0);
    eventually("the unanswered question to count", || r.news(&lead) == 1 && r.st.store.thread(&lead.id).unwrap().status == "idle").await;
    r.call(Owner::Lead, &lead.id, "message_worker", json!({"id": owner.id, "text": "CSV."})).await.unwrap();
    wake("Go on once more").await.unwrap();
    eventually("the quiet end", || r.heard("once more") == 1 && r.news(&lead) == 0 && r.st.store.thread(&lead.id).unwrap().status == "idle").await;

    // The owner alone hands in. Its review passes, the lead reports, and Council closes the lead.
    fs::write(r.d.path().join("says"), "The export button writes CSV. Nothing is missing.").unwrap();
    let head = "c".repeat(40);
    fs::write(r.d.path().join("head"), &head).unwrap();
    fs::write(r.d.path().join("message"), claude_cloud::done_line(&owner, 1)).unwrap();
    minutes_pass(&r.st, &owner, 1);
    autopilot::advance(&r.st, &r.sink, &owner.id).await;
    let reviewer = reviewers(&r.st, &owner).remove(0);
    assert_ne!(reviewer.id, lead.id);
    cloud_verdict(&r.st, &r.sink, &reviewer, &head, true).await;
    eventually("the owner to be done", || r.st.store.thread(&owner.id).unwrap().status == "done").await;
    eventually("the result", || r.heard("passed its review and is done") == 1).await;
    eventually("the lead to be done", || r.st.store.thread(&lead.id).unwrap().status == "done").await;
    eventually("its report", || r.notes("Its report: The export button writes CSV. Nothing is missing.") == 1).await;
    assert_eq!(r.notes("passed independent review"), 1, "the coordinator hears of the review as always");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_running_lead_the_coordinator_hears_everything() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    let owner = r.owner(&lead.id).await;
    super::super::stop(&r.st, &lead.id).await.unwrap();
    wait_status(&r.st, &lead.id, &["stopped"]).await;
    r.asks(&owner, 0, "CSV or JSON?").await;
    assert_eq!((r.notes("CSV or JSON?"), r.heard("CSV or JSON?")), (1, 0));
    assert_eq!(r.st.store.thread(&lead.id).unwrap().status, "stopped", "Council never starts one again that somebody stopped");
}

/// Its process is gone after Council restarted, but it had ended its turn: it only waited.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_lead_without_a_process_is_started_again_for_a_question() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    let owner = r.owner(&lead.id).await;
    // On a busy computer its process can take longer to go than `stop_and_wait` waits.
    super::super::confirm_stopped(&r.st, &lead.id, std::time::Duration::from_secs(60)).await.unwrap();
    wait_status(&r.st, &lead.id, &["stopped"]).await;
    r.st.store.conn().execute("UPDATE threads SET status='idle' WHERE id=?1", [&lead.id]).unwrap();
    // Every slot is taken for now, so it waits its turn.
    r.st.settings.write().unwrap().max_workers = 1;
    let busy = r.st.store.create_thread(&r.project.id, "Busy", "-", "claude", "a", None, "read_only", "user").unwrap();
    r.st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&busy.id]).unwrap();
    r.asks(&owner, 0, "CSV or JSON?").await;
    let starts = || fs::read_to_string(r.d.path().join("lead-args")).unwrap().lines().count();
    assert_eq!((starts(), super::super::is_running(&r.st, &lead.id).await), (1, false), "not over the limit");
    r.st.store.conn().execute("UPDATE threads SET status='stopped' WHERE id=?1", [&busy.id]).unwrap();
    r.st.store.conn().execute("UPDATE worker_instructions SET next_at=0", []).unwrap();
    crate::projects::instructions::reconcile(&r.st, &r.sink).await;
    eventually("the question", || r.heard("CSV or JSON?") == 1).await;
    let starts = fs::read_to_string(r.d.path().join("lead-args")).unwrap();
    assert!(starts.lines().last().unwrap().contains(&format!("Thread {} \\\\\"Export button\\\\\" (owner)", owner.number)) || starts.lines().last().unwrap().contains("(owner), cloud_pending"), "it is told where its workers stand");
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_its_work_closes_the_lead() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    let owner = r.owner(&lead.id).await;
    let _ = web_watch::summary(&r.st.store, &owner).unwrap();
    r.call(Owner::Coordinator, "planner", "mark_worker_done", json!({"id": owner.id, "reason": "not wanted", "not_needed": true, "force": true})).await.unwrap();
    eventually("the lead to be done", || r.st.store.thread(&lead.id).unwrap().status == "done").await;
    assert_eq!((r.heard("passed its review"), r.notes("Its report")), (0, 0));
}

/// A Codex task has no check-ins, so its question is only in what it says at the end of a turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_workers_question_reaches_the_lead_once_per_turn() {
    for role in ["owner", "part"] {
        let r = rig();
        let lead = r.lead(json!({})).await;
        let mut worker = r.owner(&lead.id).await;
        if role == "part" {
            let part = json!({"title": "Docs", "task": "Do the thing: write the docs.", "request_id": "guide", "backend": "claude", "files": ["docs/export.md"], "output": "The export docs", "why_parallel": "They don't wait for the code"});
            let row = r.call(Owner::Lead, &lead.id, "spawn_worker", part).await.unwrap();
            worker = r.st.store.thread(row["id"].as_str().unwrap()).unwrap();
            assert!(delivery::part(&r.st.store, &worker.id).unwrap().is_some());
        }
        let turn = |says: &str| {
            r.st.store.add_item(&worker.id, "assistant", "Codex", says, None, None, None).unwrap();
            completed_turn(&r.st, &worker);
        };
        let row = |sql: &str| { r.st.store.conn().execute(sql, [&worker.id]).unwrap(); };
        row("UPDATE threads SET backend='codex',session_id='cloud-thread-1' WHERE id=?1");
        let heard_once = |text: &'static str| {
            let r = &r;
            let id = worker.id.clone();
            async move {
                for _ in 0..3 {
                    autopilot::advance(&r.st, &r.sink, &id).await;
                }
                eventually(text, || r.heard(text) == 1).await;
                assert_eq!(r.notes(text), 0, "{text}");
            }
        };

        // Its branch is still at the commit it started from.
        fs::write(r.d.path().join("head"), "b".repeat(40)).unwrap();
        fs::write(r.d.path().join("comparison"), "0").unwrap();
        turn("CSV or JSON?");
        heard_once("CSV or JSON?").await;
        turn("With a header row?");
        heard_once("With a header row?").await;

        // It never pushed, although Council asked it to once.
        fs::remove_file(r.d.path().join("head")).unwrap();
        r.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,'','publish',1,1)", [&worker.id]).unwrap();
        row("UPDATE threads SET updated_at=2 WHERE id=?1");
        turn("Which folder?");
        heard_once("Which folder?").await;

        // It pushed a checkpoint, was asked whether that is ready, and asks something each time.
        let head = "c".repeat(40);
        fs::write(r.d.path().join("head"), &head).unwrap();
        fs::write(r.d.path().join("comparison"), "1").unwrap();
        r.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,?2,'ask-ready',1,1)", [&worker.id, &head]).unwrap();
        turn("Which delimiter?");
        heard_once("Which delimiter?").await;
        turn("Which encoding?");
        heard_once("Which encoding?").await;

        // Its commit is under review when it answers the lead.
        r.st.store.add_item(&worker.id, "assistant", "Codex", "Ready.", None, None, None).unwrap();
        delivery::mark_ready(&r.st.store, &worker, &head, "its finish line").unwrap();
        r.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,?2,'review:test',1,1)", [&worker.id, &head]).unwrap();
        r.st.store.add_item(&worker.id, "user", leads::SENDER, "Quote every field.", None, None, None).unwrap();
        turn(&format!("{}Even the numbers?", "I quoted the text fields. ".repeat(80)));
        heard_once("Even the numbers?").await;

        // The answer to the coordinator or the user is theirs, once it has their message.
        for from in ["Coordinator", "You"] {
            let quiet = || leads::quiet(&r.st.store.conn(), &worker.id).unwrap();
            assert!(quiet());
            let asked = r.st.store.add_item(&worker.id, "user", from, "Which version?", None, Some("cloud_queued"), None).unwrap();
            assert!(quiet(), "it hasn't read it yet");
            r.st.store.conn().execute("UPDATE thread_items SET status='cloud_sent' WHERE id=?1", [&asked.id]).unwrap();
            turn("Version 2.");
            assert!(!quiet(), "{from}");
            autopilot::advance(&r.st, &r.sink, &worker.id).await;
            assert_eq!(r.heard("Version 2."), 0, "{from}");
            r.st.store.add_item(&worker.id, "user", leads::SENDER, "Go on.", None, None, None).unwrap();
        }

        // Without a lead to hear it, the coordinator gets the end of the turn as before.
        super::super::stop(&r.st, &lead.id).await.unwrap();
        wait_status(&r.st, &lead.id, &["stopped"]).await;
        assert!(!leads::quiet(&r.st.store.conn(), &worker.id).unwrap());
    }
}

/// A question isn't lost with the lead that was reading it: stopped, failed, or cut off by a restart.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_question_goes_to_the_coordinator_once_its_lead_is_gone() {
    for case in ["stopped", "failed", "restart", "handoffs off"] {
        let r = rig();
        let lead = r.lead(json!({})).await;
        let owner = r.owner(&lead.id).await;
        fs::write(r.d.path().join("busy"), "").unwrap();
        r.asks(&owner, 0, "CSV or JSON?").await;
        eventually("the question", || r.heard("CSV or JSON?") == 1).await;
        crate::projects::instructions::reconcile(&r.st, &r.sink).await;
        assert_eq!(r.notes("CSV or JSON?"), 0, "{case}: the lead still has it");
        match case {
            "stopped" => {
                super::super::stop(&r.st, &lead.id).await.unwrap();
                // Its status change alone is enough.
                eventually("the note", || r.notes("CSV or JSON?") == 1).await;
            }
            "failed" => r.st.store.set_thread_status(&lead.id, "failed", None).unwrap(),
            "restart" => {
                r.st.store.mark_threads_interrupted().unwrap();
                r.st.workers.lock().await.remove(&lead.id);
            }
            _ => {
                r.st.settings.write().unwrap().autonomous_handoffs = false;
                autopilot::sync_enabled(&r.st);
            }
        }
        for _ in 0..3 {
            crate::projects::instructions::reconcile(&r.st, &r.sink).await;
        }
        assert_eq!(r.notes("CSV or JSON?"), 1, "{case}");
        let _ = fs::remove_file(r.d.path().join("busy"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_lead_needs_outlives_its_next_turn() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    r.owner(&lead.id).await;
    let wake = |text: &'static str| super::super::send(r.st.clone(), r.sink.clone(), &lead.id, text, "Council");
    fs::write(r.d.path().join("says"), format!("{}\n- **FOR_COORDINATOR:** which format?", "The worker is busy. ".repeat(100))).unwrap();
    wake("One").await.unwrap();
    eventually("the first turn", || r.heard("One") == 1).await;
    fs::remove_file(r.d.path().join("says")).unwrap();
    wake("Two").await.unwrap();
    eventually("the next turn", || r.heard("Two") == 1).await;
    r.idle(&lead.id).await;
    eventually("the note", || r.notes("which format?") == 1).await;
    crate::projects::instructions::reconcile(&r.st, &r.sink).await;
    assert_eq!((r.notes("which format?"), r.news(&lead)), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn with_handoffs_off_the_coordinator_hears_every_turn() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    let owner = r.owner(&lead.id).await;
    let quiet = |id: &str| leads::quiet(&r.st.store.conn(), id).unwrap();
    assert!(quiet(&owner.id) && quiet(&lead.id) && leads::listening(&r.st, &owner).is_some());
    r.st.settings.write().unwrap().autonomous_handoffs = false;
    autopilot::sync_enabled(&r.st);
    assert!(!quiet(&owner.id) && !quiet(&lead.id) && leads::listening(&r.st, &owner).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lead_cannot_start_work_again_that_was_closed_as_not_needed() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    let owner = r.owner(&lead.id).await;
    fs::write(r.d.path().join("busy"), "").unwrap();
    super::super::send(r.st.clone(), r.sink.clone(), &lead.id, "Go", "Council").await.unwrap();
    wait_status(&r.st, &lead.id, &["working"]).await;
    let _ = web_watch::summary(&r.st.store, &owner).unwrap();
    r.call(Owner::Coordinator, "planner", "mark_worker_done", json!({"id": owner.id, "reason": "not wanted", "not_needed": true, "force": true})).await.unwrap();
    let mut again = owner_args();
    again["request_id"] = json!("owner-2");
    r.refused(Owner::Lead, &lead.id, "spawn_worker", again, "isn't needed any more").await;
    fs::remove_file(r.d.path().join("busy")).unwrap();
    eventually("the lead to be done", || r.st.store.thread(&lead.id).unwrap().status == "done").await;
}

/// Everything is switched on while requests are open: a worker's is approved, a lead's isn't.
#[tokio::test(flavor = "multi_thread")]
async fn everything_switched_on_leaves_a_leads_open_request_alone() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    let worker = r.st.store.create_thread(&r.project.id, "Other", "-", "claude", "a", None, "edit_in_worktree", "coordinator").unwrap();
    let mut answers = vec![];
    for t in [&worker, &lead] {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        r.st.workers.lock().await.insert(t.id.clone(), super::worker::Registration::fixture(t.generation, tx));
        r.st.store.add_item(&t.id, "approval", "Bash", "git push origin main", Some(&json!({"tool":"Bash","input":{"command":"git push origin main"}})), Some("open"), Some("req-x")).unwrap();
        answers.push(rx);
    }
    super::super::approve_waiting(&r.st).await;
    assert!(answers[0].try_recv().is_ok(), "the worker's request is answered");
    assert!(answers[1].try_recv().is_err(), "the lead's isn't");
}

/// A led Codex worker whose commit is in review.
async fn codex_in_review(r: &Rig) -> (Thread, Thread) {
    let lead = r.lead(json!({})).await;
    let w = r.owner(&lead.id).await;
    r.st.store.conn().execute("UPDATE threads SET backend='codex',session_id='cloud-thread-1' WHERE id=?1", [&w.id]).unwrap();
    let head = "c".repeat(40);
    fs::write(r.d.path().join("head"), &head).unwrap();
    fs::write(r.d.path().join("comparison"), "1").unwrap();
    delivery::mark_ready(&r.st.store, &w, &head, "its finish line").unwrap();
    r.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,?2,'review:test',1,1)", rusqlite::params![w.id, head]).unwrap();
    (lead, w)
}

/// What the end (`turn`) or the start of a turn writes down in its transaction.
fn capture(r: &Rig, w: &Thread, turn: Option<&str>) {
    let t = r.st.store.thread(&w.id).unwrap();
    let c = r.st.store.conn();
    let tx = c.unchecked_transaction().unwrap();
    crate::optimization::notices::capture(&tx, &t, turn).unwrap();
    tx.commit().unwrap();
}

fn ends(r: &Rig, w: &Thread, says: &str, turn: &str) {
    r.st.store.add_item(&w.id, "assistant", "Codex", says, None, None, None).unwrap();
    completed_turn(&r.st, w);
    capture(r, w, Some(turn));
}

fn begins(r: &Rig, w: &Thread) {
    r.st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&w.id]).unwrap();
    capture(r, w, None);
}

/// The next message, whoever it is from, reaches the worker before anybody looked at its answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_workers_answer_outlives_the_next_message() {
    for asks in ["Coordinator", "You", leads::SENDER, "Council"] {
        for next in ["Coordinator", "Council", leads::SENDER] {
            for queued in [false, true] {
                let case = format!("{asks}, then {next}, queued: {queued}");
                let r = rig();
                let (_, w) = codex_in_review(&r).await;
                let to_lead = asks == leads::SENDER || asks == "Council";
                let said = |from: &str, status: &str| r.st.store.add_item(&w.id, "user", from, "Which version?", Some(&json!({"session": "cloud-thread-1"})), Some(status), None).unwrap();
                said(asks, "cloud_sent");
                let mut waits = queued.then(|| said(next, "cloud_queued"));
                ends(&r, &w, "Version 2, but is 3 allowed?", "turn-1");
                if queued {
                    autopilot::advance(&r.st, &r.sink, &w.id).await;
                }
                let next = waits.take().unwrap_or_else(|| said(next, "cloud_queued"));
                r.st.store.conn().execute("UPDATE thread_items SET status='cloud_sent' WHERE id=?1", [&next.id]).unwrap();
                begins(&r, &w);
                ends(&r, &w, "Done.", "turn-2");
                for _ in 0..3 {
                    autopilot::advance(&r.st, &r.sink, &w.id).await;
                    crate::projects::instructions::reconcile(&r.st, &r.sink).await;
                }
                if to_lead {
                    eventually(&case, || r.heard("is 3 allowed?") == 1).await;
                }
                assert_eq!((r.heard("is 3 allowed?"), r.notes("is 3 allowed?")), (usize::from(to_lead), usize::from(!to_lead)), "{case}");
                let left: i64 = r.st.store.conn().query_row("SELECT count(*) FROM lead_turns", [], |r| r.get(0)).unwrap();
                assert_eq!(left, 0, "{case}");
            }
        }
    }
}

/// The lead stops before Council looked at what its worker said.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_workers_answer_goes_to_the_coordinator_once_its_lead_is_gone() {
    let r = rig();
    let (lead, w) = codex_in_review(&r).await;
    r.st.store.add_item(&w.id, "user", leads::SENDER, "Quote every field.", None, Some("cloud_sent"), None).unwrap();
    ends(&r, &w, "Even the numbers?", "turn-1");
    super::super::stop(&r.st, &lead.id).await.unwrap();
    wait_status(&r.st, &lead.id, &["stopped"]).await;
    for _ in 0..2 {
        autopilot::advance(&r.st, &r.sink, &w.id).await;
    }
    assert_eq!((r.heard("Even the numbers?"), r.notes("Even the numbers?")), (0, 1));
}

/// A web session's check-in that answers the coordinator is the coordinator's to read.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_sessions_answer_to_the_coordinator_is_the_coordinators() {
    let r = rig();
    let lead = r.lead(json!({})).await;
    let owner = r.owner(&lead.id).await;
    r.call(Owner::Coordinator, "planner", "message_worker", json!({"id": owner.id, "text": "Use CSV."})).await.unwrap();
    r.asks(&owner, 1, "With a header row?").await;
    assert_eq!((r.heard("With a header row?"), r.notes("With a header row?")), (0, 1));
}

/// A real lead left out the provider and named a risk, and was refused for want of a Codex account.
#[tokio::test(flavor = "multi_thread")]
async fn a_leads_worker_needs_no_provider() {
    for (web, codex) in [(true, true), (true, false), (false, false)] {
        let r = rig();
        let mut config = project_input(&r.project);
        config.worker_tools.claude_cloud_default = web;
        update_project(&r.st, &r.project.id, config).unwrap();
        for a in r.st.store.accounts().unwrap().into_iter().filter(|a| a.kind == BackendKind::Codex) {
            r.st.store.remove_account(&a.id).unwrap();
        }
        if codex {
            r.st.store.add_account(BackendKind::Codex, "Codex", None).unwrap();
        }
        let lead = r.lead(json!({})).await;
        let mut args = owner_args();
        args.as_object_mut().unwrap().remove("backend");
        args["risk"] = json!("routine");
        let row = r.call(Owner::Lead, &lead.id, "spawn_worker", args).await.unwrap();
        assert_eq!((&row["provider"], &row["cloud"]), (&json!("claude"), &json!(true)), "web {web}, codex {codex}");
        // Critical work isn't moved to an account's defaults behind the user's back.
        let lead = r.lead(json!({"title": "Another"})).await;
        let mut args = owner_args();
        args["risk"] = json!("critical");
        r.refused(Owner::Lead, &lead.id, "spawn_worker", args, "Don't ask again with a lower risk").await;
    }
}

/// The project's Claude web setting is no reason to break a routing rule.
#[tokio::test(flavor = "multi_thread")]
async fn a_leads_worker_goes_where_the_rules_allow() {
    let r = rig();
    if !r.st.store.accounts().unwrap().iter().any(|a| a.kind == BackendKind::Codex) {
        r.st.store.add_account(BackendKind::Codex, "Codex", None).unwrap();
    }
    let mut config = project_input(&r.project);
    config.worker_tools.claude_cloud_default = true;
    update_project(&r.st, &r.project.id, config).unwrap();
    let lead = r.lead(json!({})).await;
    crate::orchestration::ipc::set_state(&r.st, json!({"scope": "project", "project_id": r.project.id, "policy": {"provider": "codex"}})).unwrap();
    let mut args = owner_args();
    args.as_object_mut().unwrap().remove("backend");
    let row = r.call(Owner::Lead, &lead.id, "spawn_worker", args).await.unwrap();
    assert_eq!((&row["provider"], &row["cloud"]), (&json!("codex"), &json!(true)));
}

/// A lead runs on this computer, so it and a sign-in to its account exclude each other.
#[tokio::test(flavor = "multi_thread")]
async fn a_lead_waits_while_the_user_signs_in_to_its_account() {
    let r = rig();
    let seat = r.project.coordinator_account_id.clone().unwrap();
    let closed = r.st.gate.close(&seat).unwrap();
    let args = json!({"title": "Lead the export", "task": "Get the export button built.", "backend": "claude", "account": seat, "lead": true});
    let row = r.call(Owner::Coordinator, "planner", "spawn_worker", args).await.unwrap();
    let id = row["id"].as_str().unwrap();
    coordinator::start_queued(&r.st, &r.sink).await;
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let t = r.st.store.thread(id).unwrap();
    assert_eq!((t.status.as_str(), t.account_id.as_deref()), ("queued", Some(seat.as_str())));
    assert!(!r.d.path().join("lead-args").exists(), "nothing was started");
    drop(closed);
    coordinator::start_queued(&r.st, &r.sink).await;
    r.idle(id).await;
    assert_eq!(r.heard("Get the export button built."), 1);
}

/// A lead that couldn't start a worker would only waste its turn, and Cloud first off means here.
#[tokio::test(flavor = "multi_thread")]
async fn a_lead_needs_github_and_leave_to_use_the_cloud() {
    let r = rig();
    let project = |web: bool, codex: bool| {
        let mut config = project_input(&r.st.store.project(&r.project.id).unwrap());
        (config.worker_tools.claude_cloud_default, config.worker_tools.cloud_default) = (web, codex);
        update_project(&r.st, &r.project.id, config).unwrap()
    };
    let set = |github: bool, cloud_first: bool| {
        let mut s = r.st.settings.write().unwrap();
        (s.github_enabled, s.cloud_first) = (github, cloud_first);
    };
    let args = json!({"title": "Lead", "task": "Lead it", "backend": "claude", "lead": true});
    // Only its Codex workers may run in the cloud, and there is no Codex account.
    for a in r.st.store.accounts().unwrap().iter().filter(|a| a.kind == BackendKind::Codex) {
        r.st.store.remove_account(&a.id).unwrap();
    }
    let p = project(false, true);
    set(true, false);
    assert!(!coordinator::prompt(&r.st, &p, "coordinator").contains("lead=true"));
    r.refused(Owner::Coordinator, "planner", "spawn_worker", args.clone(), "no account of a provider").await;
    r.st.store.add_account(BackendKind::Codex, "Codex", None).unwrap();
    for (github, cloud_first, web, codex, why) in [
        (false, true, true, false, "GitHub features are off"),
        (true, false, false, false, "Cloud first is off"),
        (true, true, false, false, ""),
        (true, false, true, false, ""),
        (true, false, false, true, ""),
    ] {
        let p = project(web, codex);
        set(github, cloud_first);
        assert_eq!(coordinator::prompt(&r.st, &p, "coordinator").contains("lead=true"), why.is_empty(), "github {github}, cloud first {cloud_first}, web {web}, codex {codex}");
        if !why.is_empty() {
            r.refused(Owner::Coordinator, "planner", "spawn_worker", args.clone(), why).await;
        }
    }
    // Only the Codex workers of this project may run in the cloud, so a lead's Claude worker may not.
    let lead = r.lead(json!({})).await;
    r.refused(Owner::Lead, &lead.id, "spawn_worker", owner_args(), "doesn't let claude work run there").await;
    // Only its Claude workers may. With Claude nearly out, the work doesn't move to Codex; it runs on
    // what Claude has left. With Cloud first on it moves.
    for (cloud_first, left, provider) in [(false, 1., "claude"), (false, 0., ""), (true, 1., "codex")] {
        project(true, false);
        set(true, false);
        for a in r.st.store.accounts().unwrap().iter().filter(|a| a.kind == BackendKind::Claude) {
            review_routing_tests::weekly_left(&r.st, a, 50.);
        }
        let lead = r.lead(json!({"title": format!("Lead {provider}")})).await;
        for a in r.st.store.accounts().unwrap().iter().filter(|a| a.kind == BackendKind::Claude) {
            review_routing_tests::weekly_left(&r.st, a, left);
        }
        set(true, cloud_first);
        if provider.is_empty() {
            r.refused(Owner::Lead, &lead.id, "spawn_worker", owner_args(), "doesn't let codex work run there").await;
        } else {
            assert_eq!(r.owner(&lead.id).await.backend, provider, "cloud first {cloud_first}");
        }
    }
    // Only Codex may, and it is nearly out. A named risk that no rule covers still starts there.
    project(false, true);
    set(true, false);
    let codex = r.st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    for a in r.st.store.accounts().unwrap() {
        review_routing_tests::weekly_left(&r.st, &a, if a.id == codex.id { 1. } else { 50. });
    }
    let lead = r.lead(json!({"title": "Lead a risk"})).await;
    let mut risky = owner_args();
    (risky["backend"], risky["risk"]) = (json!("codex"), json!("high"));
    let row = r.call(Owner::Lead, &lead.id, "spawn_worker", risky).await.unwrap();
    assert_eq!(r.st.store.thread(row["id"].as_str().unwrap()).unwrap().backend, "codex");
}

/// The coordinator holds the work when it starts the lead. The worker that owns it has the hold from
/// its start, whichever way the hold came to be, and `hold_pr` may name either of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_hold_given_to_a_lead_is_on_the_worker_that_owns_the_work() {
    let r = rig();
    let args = json!({"title": "Lead", "task": "Lead it", "backend": "claude", "lead": true, "hold_pr": " "});
    r.refused(Owner::Coordinator, "planner", "spawn_worker", args, "says why").await;
    let lead = r.lead(json!({"hold_pr": "the user wants to look first"})).await;
    let owner = r.owner(&lead.id).await;
    assert_eq!(auto_publish::held(&r.st, &owner.id).as_deref(), Some("the user wants to look first"));
    // Nobody else's lead has it.
    let other = r.lead(json!({"title": "Another"})).await;
    let theirs = r.owner(&other.id).await;
    assert!(auto_publish::held(&r.st, &theirs.id).is_none());

    let held = |id: &str| auto_publish::held(&r.st, id);
    let hold = async |id: &str, args: serde_json::Value| {
        let mut a = json!({"id": id});
        a.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
        tools::call(&r.st, &Grant { project_id: r.project.id.clone(), thread_id: "planner".into(), owner: Owner::Coordinator }, "hold_pr", &a).await.unwrap()
    };
    // Naming the lead reaches the owner it has, and naming the owner reaches the lead.
    let said = hold(&other.id, json!({"hold": true, "reason": "look first"})).await;
    assert!(said.contains(&format!("Thread {} (Export button) is on hold", theirs.number)), "{said}");
    assert_eq!((held(&other.id), held(&theirs.id)), (Some("look first".into()), Some("look first".into())));
    hold(&theirs.id, json!({"hold": false})).await;
    assert_eq!((held(&other.id), held(&theirs.id)), (None, None));
    // Before there is an owner, both changes of mind count for the one that comes.
    let later = r.lead(json!({"title": "Held later"})).await;
    hold(&later.id, json!({"hold": true, "reason": "wait"})).await;
    assert_eq!(held(&r.owner(&later.id).await.id).as_deref(), Some("wait"));
    let free = r.lead(json!({"title": "Let go", "hold_pr": "wait"})).await;
    let said = hold(&free.id, json!({"hold": false})).await;
    assert!(said.contains("isn't on hold any more"), "{said}");
    assert_eq!(held(&r.owner(&free.id).await.id), None);
    // The same request again with a hold is the same lead, and its work is on hold.
    let twice = r.lead(json!({"title": "Twice"})).await;
    let mine = r.owner(&twice.id).await;
    let args = json!({"title": "Twice", "task": "Get the export button built.", "backend": "claude", "lead": true, "hold_pr": "wait"});
    let row = r.call(Owner::Coordinator, "planner", "spawn_worker", args.clone()).await.unwrap();
    assert_eq!((row["id"].as_str(), held(&mine.id).as_deref()), (Some(twice.id.as_str()), Some("wait")));
    assert!(row["note"].as_str().unwrap().contains("on hold"), "{row}");
    // Another issue is other work.
    let mut issue = args;
    issue["issue"] = json!(7);
    assert_ne!(r.call(Owner::Coordinator, "planner", "spawn_worker", issue).await.unwrap()["id"], json!(twice.id));
}

/// A held owner that was lost gets a held replacement. One closed as not needed gets none.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_owner_can_be_replaced_unless_it_is_not_needed() {
    for not_needed in [false, true] {
        let r = rig();
        let lead = r.lead(json!({"hold_pr": "look first"})).await;
        let owner = r.owner(&lead.id).await;
        r.st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&lead.id]).unwrap();
        let grant = Grant { project_id: r.project.id.clone(), thread_id: "planner".into(), owner: Owner::Coordinator };
        tools::call(&r.st, &grant, "mark_worker_done", &json!({"id": owner.id, "reason": "its session was lost", "force": true, "not_needed": not_needed})).await.unwrap();
        let mut again = owner_args();
        again["request_id"] = json!("owner-2");
        if not_needed {
            r.refused(Owner::Lead, &lead.id, "spawn_worker", again, "isn't needed any more").await;
        } else {
            let row = r.call(Owner::Lead, &lead.id, "spawn_worker", again).await.unwrap();
            assert_ne!(row["id"], json!(owner.id));
            assert_eq!(auto_publish::held(&r.st, row["id"].as_str().unwrap()).as_deref(), Some("look first"));
        }
    }
}

/// Codex as the lead: a real process that speaks `codex app-server`, from its start to its report.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_lead_runs_a_deliverable() {
    use std::os::unix::fs::PermissionsExt;
    let r = rig();
    let cli = r.d.path().join("codex-cli");
    let cloud = r.d.path().join("fake");
    fs::write(&cli, format!("#!/bin/sh\ncase \" $* \" in *\" app-server \"*|*\" features \"*|*\" mcp \"*) exec python3 -B {} {} \"$@\";; esac\nexec {} \"$@\"\n",
        fake("fake_codex_lead.py"), r.d.path().display(), cloud.display())).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    r.st.settings.write().unwrap().codex_path = cli.display().to_string();
    if !r.st.store.accounts().unwrap().iter().any(|a| a.kind == BackendKind::Codex) {
        r.st.store.add_account(BackendKind::Codex, "Codex", None).unwrap();
    }

    // It starts here, as a reader, without the user's own tools. Everything doesn't widen it.
    fs::write(r.d.path().join("tries"), "git push origin main").unwrap();
    let lead = r.lead(json!({"backend": "codex"})).await;
    assert_eq!((lead.backend.as_str(), lead.profile.as_str(), lead.cloud), ("codex", "read_only", false));
    assert_eq!(fs::read_to_string(r.d.path().join("answered")).unwrap().trim(), "\"decline\"");
    let start: serde_json::Value = serde_json::from_str(fs::read_to_string(r.d.path().join("lead-args")).unwrap().lines().next().unwrap()).unwrap();
    assert_eq!(start["config"]["permissions"]["council"]["extends"], ":read-only");
    assert_eq!(start["config"]["permissions"]["council"]["network"]["enabled"], false);
    assert!(start["developerInstructions"].as_str().unwrap().contains(leads::REPORT), "it knows it is a lead");
    let args = start["args"].to_string();
    assert!(args.contains("mcp_servers.mine.enabled=false") && args.contains(r#""--disable","apps""#), "{args}");

    // A worker's question reaches it, and what it needs reaches the coordinator.
    let owner = r.owner(&lead.id).await;
    fs::write(r.d.path().join("says"), "FOR_COORDINATOR: which format does the user want?").unwrap();
    r.asks(&owner, 0, "CSV or JSON?").await;
    eventually("the question", || r.heard("CSV or JSON?") == 1).await;
    eventually("what it needs", || r.notes("which format does the user want?") == 1).await;
    r.idle(&lead.id).await;
    r.call(Owner::Lead, &lead.id, "message_worker", json!({"id": owner.id, "text": "CSV."})).await.unwrap();

    // Its process is gone: the next question starts it again, in the same Codex session.
    super::super::confirm_stopped(&r.st, &lead.id, std::time::Duration::from_secs(60)).await.unwrap();
    wait_status(&r.st, &lead.id, &["stopped"]).await;
    r.st.store.conn().execute("UPDATE threads SET status='idle' WHERE id=?1", [&lead.id]).unwrap();
    fs::remove_file(r.d.path().join("says")).unwrap();
    r.asks(&owner, 1, "With a header row?").await;
    eventually("the second question", || r.heard("With a header row?") == 1).await;
    let again: serde_json::Value = serde_json::from_str(fs::read_to_string(r.d.path().join("lead-args")).unwrap().lines().last().unwrap()).unwrap();
    assert_eq!((&again["method"], &again["threadId"]), (&json!("thread/resume"), &json!("codex-lead-session")));
    r.idle(&lead.id).await;
    r.call(Owner::Lead, &lead.id, "message_worker", json!({"id": owner.id, "text": "Yes."})).await.unwrap();

    // The work passes its review, the lead reports, and Council closes it.
    fs::write(r.d.path().join("says"), "The export button writes CSV.").unwrap();
    let head = "c".repeat(40);
    fs::write(r.d.path().join("head"), &head).unwrap();
    fs::write(r.d.path().join("message"), claude_cloud::done_line(&owner, 2)).unwrap();
    minutes_pass(&r.st, &owner, 1);
    autopilot::advance(&r.st, &r.sink, &owner.id).await;
    let reviewer = reviewers(&r.st, &owner).remove(0);
    cloud_verdict(&r.st, &r.sink, &reviewer, &head, true).await;
    eventually("the lead to be done", || r.st.store.thread(&lead.id).unwrap().status == "done").await;
    eventually("its report", || r.notes("Its report: The export button writes CSV.") == 1).await;
}

/// Nobody can pick a look in a lead's chat, so such work goes back to the coordinator.
#[tokio::test(flavor = "multi_thread")]
async fn a_lead_starts_no_work_about_looks() {
    let r = rig();
    let lead = r.lead(json!({"title": "Lead the rain", "task": "Make the rain look better.", "visual": false})).await;
    let mut a = owner_args();
    a["title"] = json!("Better rain");
    for (visual, why) in [(json!(null), "the task says \"rain\""), (json!(true), "isn't a lead's")] {
        if !visual.is_null() {
            a["visual"] = visual;
        }
        let e = r.call(Owner::Lead, &lead.id, "spawn_worker", a.clone()).await.unwrap_err().to_string();
        assert!(e.contains(why) && e.contains("tell the coordinator"), "{e}");
    }
    a["visual"] = json!(false);
    r.call(Owner::Lead, &lead.id, "spawn_worker", a).await.unwrap();
}
