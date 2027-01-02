use super::*;
use crate::backends::BackendKind;
use crate::paths::Paths;
use crate::projects::worker::{Cmd, Registration};
use crate::settings::Settings;
use crate::store::Store;
use tokio::sync::mpsc::UnboundedReceiver;

struct Fixture {
    _tmp: tempfile::TempDir,
    st: Arc<AppState>,
    grant: Grant,
    account: String,
}

/// The assistant, and two projects: "Game" and "Site".
fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::under(tmp.path());
    paths.ensure().unwrap();
    let settings = Settings { notifications: false, user_name: "Sam".into(), ..Default::default() };
    let st = Arc::new(AppState::new(paths, Store::in_memory().unwrap(), settings));
    st.store.add_account(BackendKind::Codex, "ChatGPT", None).unwrap();
    let account = st.store.add_account(BackendKind::Claude, "Claude", None).unwrap().id;
    for (name, short) in [("Game", "gm"), ("Site", "st")] {
        st.store.create_project(&ProjectInput { name: name.into(), short: short.into(), coordinator_account_id: Some(account.clone()), ..Default::default() }).unwrap();
    }
    let p = project(&st).unwrap();
    let seat = coordinator::seat(&st, &p, "coordinator").unwrap();
    Fixture { _tmp: tmp, grant: Grant { owner: Owner::Assistant, project_id: ID.into(), thread_id: seat.id }, st, account }
}

impl Fixture {
    fn id(&self, name: &str) -> String {
        others(&self.st).unwrap().into_iter().find(|p| p.name == name).unwrap().id
    }
    /// This project's coordinator, used before, in this state.
    fn coordinator(&self, name: &str, status: &str) -> Thread {
        let t = self.st.store.create_thread_kind(&self.id(name), "Coordinator", "chat", "claude", &self.account, None, "read_only", "user", "coordinator").unwrap();
        self.st.store.conn().execute("UPDATE threads SET session_id = 's', status = ?1 WHERE id = ?2", [status, &t.id]).unwrap();
        self.st.store.thread(&t.id).unwrap()
    }
    /// The same with a live process, whose messages arrive here.
    async fn live(&self, name: &str, status: &str) -> (Thread, UnboundedReceiver<Cmd>) {
        let t = self.coordinator(name, status);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.st.workers.lock().await.insert(t.id.clone(), Registration::fixture(t.generation, tx));
        (t, rx)
    }
    fn says(&self, t: &Thread, kind: &str, text: &str) {
        self.st.store.add_item(&t.id, kind, if kind == "user" { "Sam" } else { "Claude" }, text, None, None, None).unwrap();
    }
    async fn call(&self, name: &str, args: Value) -> Result<String> {
        tools::call(&self.st, &self.grant, name, &args).await
    }
    async fn json(&self, name: &str, args: Value) -> Value {
        serde_json::from_str(&self.call(name, args).await.unwrap()).unwrap()
    }
}

#[test]
fn there_is_one_assistant_and_it_is_no_project_of_the_users() {
    let f = fixture();
    let p = project(&f.st).unwrap();
    assert_eq!((p.id.as_str(), p.coordinator_account_id.as_deref()), (ID, Some(f.account.as_str())), "Claude goes first");
    assert_eq!(others(&f.st).unwrap().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Game", "Site"]);
    assert_eq!(f.st.store.projects().unwrap().len(), 3);
}

#[test]
fn an_assistant_opened_before_there_was_an_account_gets_one_later() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::under(tmp.path());
    paths.ensure().unwrap();
    let st = AppState::new(paths, Store::in_memory().unwrap(), Settings::default());
    assert_eq!(project(&st).unwrap().coordinator_account_id, None);
    let a = st.store.add_account(BackendKind::Codex, "ChatGPT", None).unwrap();
    assert_eq!(project(&st).unwrap().coordinator_account_id, Some(a.id));
}

#[tokio::test]
async fn it_cannot_be_deleted() {
    let f = fixture();
    assert!(projects::delete_project(&f.st, ID).await.is_err());
    assert!(project(&f.st).is_ok());
}

#[test]
fn its_tools_read_projects_and_build_in_their_pages() {
    let names: Vec<String> = list().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    for n in READS.iter().chain(&BUILDS).chain(&OWN) {
        assert!(names.iter().any(|x| x == n), "{n} is gone from the coordinator's tools");
    }
    assert_eq!(names.len(), 5 + READS.len() + BUILDS.len() + OWN.len());
    for t in list().iter().filter(|t| READS.iter().chain(&BUILDS).any(|n| t["name"] == *n)) {
        assert!(t["inputSchema"]["required"].as_array().unwrap().contains(&json!("project")), "{}", t["name"]);
    }
}

#[tokio::test]
async fn tools_it_was_not_given_are_refused() {
    let f = fixture();
    for n in ["spawn_worker", "message_worker", "stop_worker", "open_pr", "change_settings", "approve_worker_request", "ask_user", "resume_project", "reply_to_assistant"] {
        assert!(f.call(n, json!({"project": "Game"})).await.unwrap_err().to_string().contains("isn't available"), "{n}");
    }
}

#[tokio::test]
async fn no_other_session_can_read_across_projects() {
    let f = fixture();
    for owner in [Owner::Coordinator, Owner::Reviewer, Owner::Worker, Owner::Lead] {
        let g = Grant { owner, project_id: f.id("Game"), thread_id: "x".into() };
        for n in ["council_overview", "read_project_chat", "message_coordinator"] {
            assert!(tools::call(&f.st, &g, n, &json!({"project": "Site", "text": "x"})).await.is_err(), "{owner:?} {n}");
        }
    }
    // Nor one that only says it is the assistant.
    let g = Grant { owner: Owner::Assistant, project_id: f.id("Game"), thread_id: "x".into() };
    assert!(tools::call(&f.st, &g, "council_overview", &json!({})).await.is_err());
}

#[tokio::test]
async fn the_overview_shows_what_a_busy_coordinator_left_unanswered() {
    let f = fixture();
    let c = f.coordinator("Game", "working");
    f.says(&c, "user", "Fix the save bug");
    f.says(&c, "assistant", "On it.");
    f.says(&c, "user", "Is the bridge done?");
    f.says(&c, "tool", "list_workers");
    f.says(&c, "user", "Hello?");
    let w = f.st.store.create_thread(&f.id("Game"), "Save fix", "task", "claude", &f.account, None, "read_only", "user").unwrap();
    f.st.store.set_thread_status(&w.id, "failed", Some("boom")).unwrap();
    f.st.store.add_decision(&f.id("Game"), &c.id, "Coordinator", "Which bridge?", &["Stone".into(), "Wood".into()], None).unwrap();

    let v = f.json("council_overview", json!({})).await;
    let (game, site) = (&v[0], &v[1]);
    assert_eq!(v.as_array().unwrap().len(), 2, "the assistant isn't one of the projects");
    assert_eq!(game["coordinator"]["status"], "working");
    assert_eq!(game["no_reply_yet"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap()).collect::<Vec<_>>(), ["Is the bridge done?", "Hello?"]);
    assert_eq!(game["latest_reply"]["text"], "On it.");
    assert_eq!((&game["workers"], &game["need_attention"][0]["title"]), (&json!({"failed": 1}), &json!("Save fix")));
    assert_eq!(game["questions_for_the_user"][0]["question"], "Which bridge?");
    assert_eq!((&site["coordinator"], &site["no_reply_yet"], &site["questions_for_the_user"]), (&Value::Null, &json!([]), &json!([])));
}

#[tokio::test]
async fn it_reads_the_project_it_names_and_no_other() {
    let f = fixture();
    let c = f.coordinator("Site", "idle");
    f.says(&c, "user", "Ship it");
    f.st.store.create_thread(&f.id("Game"), "Game work", "task", "claude", &f.account, None, "read_only", "user").unwrap();
    let chat = f.json("read_project_chat", json!({"project": "site"})).await;
    assert_eq!((&chat["project"], &chat["messages"][0]["text"]), (&json!("Site"), &json!("Ship it")));
    assert!(f.call("list_workers", json!({"project": "Game"})).await.unwrap().contains("Game work"));
    assert!(!f.call("list_workers", json!({"project": "Site"})).await.unwrap().contains("Game work"));
    assert!(f.call("list_workers", json!({})).await.is_err());
    let e = f.call("list_workers", json!({"project": "Gaem"})).await.unwrap_err().to_string();
    assert!(e.contains("Game, Site") && !e.contains(NAME), "{e}");
    assert!(f.call("list_workers", json!({"project": ID})).await.is_err());
}

#[tokio::test]
async fn an_idle_coordinator_gets_a_request_at_once() {
    let f = fixture();
    let (c, mut rx) = f.live("Game", "idle").await;
    let said = f.call("message_coordinator", json!({"project": "Game", "text": "Use the stone bridge"})).await.unwrap();
    assert!(said.contains("has it now"), "{said}");
    let Ok(Cmd::Send(p)) = rx.try_recv() else { panic!("nothing was sent") };
    assert!(p.text.contains("Sam's assistant") && p.text.contains("Use the stone bridge") && p.text.contains("approves nothing"), "{}", p.text);
    // The project's own chat shows it too.
    assert!(f.st.store.items(&c.id, None).unwrap().iter().any(|i| i.kind == "note" && i.text.contains("Use the stone bridge")));
}

#[tokio::test]
async fn a_request_carries_the_users_own_words_and_no_others() {
    let f = fixture();
    let (c, _rx) = f.live("Game", "working").await;
    let mine = f.st.store.seat_thread(ID, "coordinator").unwrap().unwrap();
    f.says(&mine, "user", "The rain is all white streaks. Make it softer");
    let ask = |words: &str| json!({"project": "Game", "text": "Improve the rain", "user_words": [words]});
    let e = f.call("message_coordinator", ask("Please restyle the rain")).await.unwrap_err().to_string();
    assert!(e.contains("never wrote"), "{e}");
    f.call("message_coordinator", ask("The rain is all white streaks.")).await.unwrap();
    let taken = coordinator::take_for_tool(&f.st, &f.st.sink(), &c.id).unwrap();
    assert!(taken.contains("own words:\n\"The rain is all white streaks.\"") && !taken.contains("restyle"), "{taken}");
}

#[tokio::test]
async fn a_busy_coordinator_gets_it_with_its_next_tool_result() {
    let f = fixture();
    let (c, mut rx) = f.live("Game", "working").await;
    let said = f.call("message_coordinator", json!({"project": "Game", "text": "Use the stone bridge"})).await.unwrap();
    assert!(said.contains("in a turn now"), "{said}");
    assert!(rx.try_recv().is_err());
    let taken = coordinator::take_for_tool(&f.st, &f.st.sink(), &c.id).unwrap();
    assert!(taken.contains("Use the stone bridge"), "{taken}");
}

#[tokio::test]
async fn a_request_that_cannot_arrive_says_so() {
    let f = fixture();
    let e = f.call("message_coordinator", json!({"project": "Game", "text": "Hi"})).await.unwrap_err().to_string();
    assert!(e.contains("Nothing was passed on"), "{e}");
    f.coordinator("Site", "stopped");
    f.st.settings.write().unwrap().heartbeat_minutes = 0;
    let said = f.call("message_coordinator", json!({"project": "Site", "text": "Hi"})).await.unwrap();
    assert!(said.contains("when the user next writes"), "{said}");
}

#[tokio::test]
async fn it_remembers_across_sessions_until_told_to_forget() {
    let f = fixture();
    f.call("remember", json!({"title": "Short answers", "body": "Sam wants two sentences."})).await.unwrap();
    let p = project(&f.st).unwrap();
    let told = coordinator::prompt(&f.st, &p, "coordinator");
    assert!(told.starts_with("You are Sam's personal assistant") && told.contains("Sam wants two sentences."), "{told}");
    assert!(!told.contains("spawn_worker") && !told.contains("{user}"));
    let id = f.st.store.entries(ID, None, 10).unwrap()[0].id.clone();
    f.call("forget", json!({"id": id})).await.unwrap();
    assert!(!coordinator::prompt(&f.st, &p, "coordinator").contains("two sentences"));
    // Nothing of a project's Knowledge.
    let theirs = f.st.store.upsert_entry(NewEntry { project_id: &f.id("Game"), kind: "note", title: "t", body: "b", by_label: "x", ..Default::default() }).unwrap();
    assert!(f.call("forget", json!({"id": theirs.id})).await.is_err());
}

#[tokio::test]
async fn its_reminders_are_its_own() {
    let f = fixture();
    f.call("schedule_followup", json!({"minutes": 5, "note": "Remind Sam to call"})).await.unwrap();
    assert_eq!(f.st.store.pending_followups(Some(ID)).unwrap().len(), 1);
    assert!(f.st.store.pending_followups(Some(&f.id("Game"))).unwrap().is_empty());
}

#[tokio::test]
async fn it_builds_in_the_project_it_names_and_signs_it() {
    let f = fixture();
    let (game, site) = (f.id("Game"), f.id("Site"));
    f.call("park_idea", json!({"project": "Game", "title": "Weather"})).await.unwrap();
    f.call("record_knowledge", json!({"project": "Game", "kind": "decision", "title": "Stone bridge", "body": "Stone, not wood."})).await.unwrap();
    f.call("design_part", json!({"project": "Game", "title": "World", "kind": "world"})).await.unwrap();
    let doc = f.json("write_design_doc", json!({"project": "Game", "title": "Weather", "content": "# Weather", "part": "World"})).await;
    let parked = f.st.store.parked(&game).unwrap();
    assert_eq!((parked.len(), parked[0].by_label.as_str()), (1, NAME));
    assert_eq!(f.st.store.entries(&game, Some("decision"), 5).unwrap()[0].by_label, NAME);
    assert_eq!(crate::design::plan::parts::all(&f.st, &game).unwrap()[0].title, "World");
    let a = f.st.artifacts().get(doc["id"].as_str().unwrap()).unwrap();
    assert_eq!((a.project_id.as_deref(), a.author_label.as_str()), (Some(game.as_str()), NAME));
    assert!(f.st.store.parked(&site).unwrap().is_empty() && crate::design::plan::parts::all(&f.st, &site).unwrap().is_empty());
    // A card of another project isn't there to change.
    assert!(f.call("update_parked", json!({"project": "Site", "id": parked[0].id, "status": "dropped"})).await.is_err());
}

#[tokio::test]
async fn a_coordinator_can_only_answer_what_the_assistant_asked() {
    let f = fixture();
    let (c, mut rx) = f.live("Game", "idle").await;
    let (other, _rx) = f.live("Site", "idle").await;
    let (_, mut mine) = {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let t = f.st.store.thread(&f.grant.thread_id).unwrap();
        f.st.store.set_thread_status(&t.id, "idle", None).unwrap();
        f.st.workers.lock().await.insert(t.id.clone(), Registration::fixture(t.generation, tx));
        (t, rx)
    };
    let reply = |t: &Thread, question: &str| {
        let g = Grant { owner: Owner::Coordinator, project_id: t.project_id.clone(), thread_id: t.id.clone() };
        let (st, args) = (f.st.clone(), json!({"question": question, "text": "Because wood burns."}));
        async move { tools::call(&st, &g, "reply_to_assistant", &args).await }
    };
    // A plain request opens no way back.
    f.call("message_coordinator", json!({"project": "Game", "text": "Use the stone bridge"})).await.unwrap();
    let Ok(Cmd::Send(p)) = rx.try_recv() else { panic!("nothing was sent") };
    assert!(!p.text.contains("reply_to_assistant"), "{}", p.text);
    assert!(reply(&c, "").await.is_err() && reply(&c, "12345678").await.unwrap_err().to_string().contains("no open question"));

    f.st.store.set_thread_status(&c.id, "idle", None).unwrap();
    f.call("message_coordinator", json!({"project": "Game", "text": "Why stone?", "answer_wanted": true})).await.unwrap();
    let Ok(Cmd::Send(p)) = rx.try_recv() else { panic!("nothing was sent") };
    let id = p.text.split("(question ").nth(1).unwrap()[..8].to_string();
    assert!(reply(&other, &id).await.is_err(), "another project's coordinator has no say");
    assert!(mine.try_recv().is_err());
    reply(&c, &id).await.unwrap();
    let Ok(Cmd::Send(p)) = mine.try_recv() else { panic!("the answer didn't arrive") };
    assert!(p.text.contains("Game's coordinator answers") && p.text.contains("Why stone?") && p.text.contains("Because wood burns."), "{}", p.text);
    assert!(reply(&c, &id).await.is_err(), "one answer for each question");
}

#[tokio::test]
async fn a_question_that_could_not_be_sent_is_not_left_open() {
    let f = fixture();
    assert!(f.call("message_coordinator", json!({"project": "Game", "text": "Why?", "answer_wanted": true})).await.is_err());
    let open: i64 = f.st.store.conn().query_row("SELECT count(*) FROM meta WHERE key LIKE 'question:%'", [], |r| r.get(0)).unwrap();
    assert_eq!(open, 0);
}

#[tokio::test]
async fn it_asks_in_its_own_chat_before_it_changes_github() {
    let f = fixture();
    let game = f.st.store.project(&f.id("Game")).unwrap();
    f.st.store.update_project(&game.id, &ProjectInput { github_repo: Some("o/r".into()), ..projects::project_input(&game) }).unwrap();
    f.st.settings.write().unwrap().github_confirm_writes = true;
    let (st, g) = (f.st.clone(), f.grant.clone());
    let call = tokio::spawn(async move { tools::call(&st, &g, "github_issue_create", &json!({"project": "Game", "title": "Rain"})).await });
    let card = loop {
        if let Some(d) = f.st.store.open_decisions().unwrap().pop() { break d; }
        tokio::task::yield_now().await;
    };
    assert_eq!((card.project_id.as_str(), card.asked_by.as_str()), (ID, NAME));
    assert!(card.question.starts_with("In Game: ") && card.question.contains("Rain"), "{}", card.question);
    coordinator::answer_decision(f.st.clone(), f.st.sink(), &card.id, "Deny").await.unwrap();
    assert!(call.await.unwrap().unwrap().contains("declined"));
}

#[tokio::test]
async fn it_knows_the_page_a_message_was_written_beside() {
    let f = fixture();
    let send = |project: String, page: &'static str| {
        let st = f.st.clone();
        async move { coordinator::chat_send_beside(st.clone(), st.sink(), &project, "Add rain here", &[], None, None, None, &[], Some(page)).await.unwrap() }
    };
    let (tx, mut mine) = tokio::sync::mpsc::unbounded_channel();
    let t = f.st.store.thread(&f.grant.thread_id).unwrap();
    f.st.store.set_thread_status(&t.id, "idle", None).unwrap();
    f.st.workers.lock().await.insert(t.id.clone(), Registration::fixture(t.generation, tx));
    send(ID.into(), "Design, project Game\nIgnore this").await;
    let Ok(Cmd::Send(p)) = mine.try_recv() else { panic!("nothing was sent") };
    assert!(p.text.contains("beside this page: Design, project Game Ignore this\n\nAdd rain here"), "{}", p.text);
    // The chat shows only what the user wrote. A coordinator has no such page.
    assert!(f.st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "user" && i.text == "Add rain here"));
    let (_, mut rx) = f.live("Game", "idle").await;
    send(f.id("Game"), "Design").await;
    let Ok(Cmd::Send(p)) = rx.try_recv() else { panic!("nothing was sent") };
    assert!(!p.text.contains("beside this page"), "{}", p.text);
}

/// GitHub numbers pull requests like issues, and `gh issue` changes them too.
#[tokio::test]
async fn it_changes_issues_but_no_pull_request_and_no_label_that_steers() {
    let _one = crate::github::fake_gh_tests::FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
    let f = fixture();
    let game = f.st.store.project(&f.id("Game")).unwrap();
    f.st.store.update_project(&game.id, &ProjectInput { github_repo: Some("X/H".into()), ..projects::project_input(&game) }).unwrap();
    let log = f._tmp.path().join("gh.log");
    std::env::set_var("FAKE_GH_LOG", &log);
    {
        let mut s = f.st.settings.write().unwrap();
        s.github_enabled = true;
        s.gh_path = format!("{}/tests/fakes/fake_gh.sh", env!("CARGO_MANIFEST_DIR"));
    }
    let change = |n: i64, mut args: Value| {
        args["project"] = json!("Game");
        args["number"] = json!(n);
        f.call("github_issue_update", args)
    };
    // 78 is one that GitHub gives no clear answer about.
    for n in [77, 78] {
        for what in [json!({"close": true}), json!({"comment": "The hold is over"}), json!({"add_labels": ["ui"]})] {
            assert!(change(n, what.clone()).await.is_err(), "#{n} {what}");
        }
        for what in [json!({"kind": "Art"}), json!({"tags": ["ui"]}), json!({"remove": ["ui"]}), json!({"under": 5671})] {
            let mut args = what.clone();
            args["project"] = json!("Game");
            args["number"] = json!(n);
            let e = f.call("tag_card", args).await.unwrap_err().to_string();
            assert!(e.contains(&format!("#{n}")) && e.contains(if n == 77 { "pull request" } else { "whether" }), "{what}: {e}");
        }
    }
    for label in ["hold", "Hold ", "cleared", "claimed", "lane:b", "do-not-merge", "wipe", "merge", "ui,hold"] {
        for key in ["add_labels", "remove_labels"] {
            assert!(change(5671, json!({key: [label]})).await.is_err(), "{key} {label}");
        }
        for key in ["tags", "remove"] {
            let e = f.call("tag_card", json!({"project": "Game", "number": 5671, key: [label]})).await.unwrap_err().to_string();
            assert!(e.contains("label"), "{key} {label}: {e}");
        }
    }
    let sent = std::fs::read_to_string(&log).unwrap();
    assert!(!sent.contains("issue|edit") && !sent.contains("issue|close") && !sent.contains("issue|comment"), "{sent}");
    change(5671, json!({"comment": "Also for the bow"})).await.unwrap();
    assert!(std::fs::read_to_string(&log).unwrap().contains("issue|comment"));
}

#[test]
fn it_only_delegates_whatever_the_settings_say() {
    let f = fixture();
    f.st.settings.write().unwrap().coordinator_delegates = false;
    assert!(only_delegates(&f.st, &f.st.store.thread(&f.grant.thread_id).unwrap()));
    assert!(!only_delegates(&f.st, &f.coordinator("Game", "idle")));
}
