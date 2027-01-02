//! The regular check, with a project whose plan has steps that nobody started. Where a model would act, the
//! tests call the same tools with the same kind of token.
use super::*;
use crate::projects::tests::cloud_autopilot_tests::claude_fixture;

pub(super) struct World {
    pub dir: tempfile::TempDir,
    pub st: Arc<AppState>,
    pub sink: Sink,
    /// A Claude web worker that was just started.
    pub web: Thread,
    pub seat: Thread,
    pub p: Project,
}

pub(super) async fn world() -> World {
    let (dir, st, sink, web) = claude_fixture().await;
    let seat = st.store.create_thread_kind(&web.project_id, "Coordinator", "-", "claude", web.account_id.as_deref().unwrap(), None, "read_only", "user", "coordinator").unwrap();
    st.store.conn().execute("UPDATE threads SET session_id='s', status='idle' WHERE id=?1", [&seat.id]).unwrap();
    let p = st.store.project(&web.project_id).unwrap();
    World { dir, seat: st.store.thread(&seat.id).unwrap(), st, sink, web, p }
}

impl World {
    pub fn part(&self, title: &str, parent: Option<&str>, summary: &str) -> String {
        plan::parts::save(&self.st, &self.p.id, plan::parts::Change { title: Some(title.into()), parent: parent.map(Into::into), summary: Some(summary.into()), ..Default::default() }, "Coordinator").unwrap()
    }
    pub async fn look(&self) -> Facts { look(&self.st, &self.p, &self.seat, now_ms()).await.unwrap() }
    pub async fn due(&self) -> Vec<String> { self.look().await.due().into_iter().map(|(i, _)| i.key.clone()).collect() }
    /// A check is under way.
    pub async fn open(&self) -> Vec<(Item, String)> {
        let f = self.look().await;
        let (due, _) = chosen(&f);
        begin(&self.st, &self.p.id, &f, &due);
        due
    }
    pub async fn tool(&self, name: &str, args: Value) -> Result<String> {
        let g = Grant { owner: Owner::Check, project_id: self.p.id.clone(), thread_id: self.seat.id.clone() };
        tools::call(&self.st, &g, name, &args).await
    }
    async fn settle(&self, outcome: Value) -> String { self.tool("settle_items", json!({"outcomes": [outcome]})).await.unwrap() }
    pub async fn end(&self, due: &[(Item, String)], ran: Result<Used>) { finish(&self.st, &self.sink, &self.p, &self.seat, due, "its time has come", now_ms(), ran).await.unwrap(); }
    fn said(&self, words: &str) -> usize { self.st.store.items(&self.seat.id, None).unwrap().iter().filter(|i| i.text.contains(words)).count() }
    fn set(&self, sql: &str, t: &Thread) { self.st.store.conn().execute(sql, [&t.id]).unwrap(); }
    /// Everything that was answered so far was answered `minutes` earlier.
    fn earlier(&self, minutes: i64) { self.st.store.conn().execute("UPDATE round_items SET at=at-?1, first_at=first_at-?1", [minutes * MINUTE]).unwrap(); }
    fn a_sign(&self, t: &Thread, at: i64) {
        self.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,?2,'seen',?3,1)", params![t.id, format!("{at:040}"), at]).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_that_nobody_started_comes_back_until_its_outcome_is_true() {
    let w = world().await;
    let phase = w.part("Phase 1: Meet and come back", None, "");
    let first = w.part("1.1 Accounts", Some(&phase), "Sign in");
    let next = w.part("1.2 Website", Some(&phase), "Starts once 1.1 is there");
    let (first, next) = (format!("step-{}", first.replace('-', "")[..8].to_owned()), format!("step-{}", next.replace('-', "")[..8].to_owned()));
    assert_eq!(w.due().await, [first.clone(), next.clone()], "the phase itself is no item, and a worker under way is none either");

    let due = w.open().await;
    let text = page(&w.st, &w.p, &w.seat, &w.look().await, &due, 0, "its time has come").unwrap();
    for part in ["1.1 Accounts", "Phase 1: Meet and come back", &next, &format!("- T{} ", w.web.number)] { assert!(text.contains(part), "no {part:?} in {text}"); }

    // Words alone settle nothing.
    for (answer, refusal) in [
        (json!({"items": [first], "outcome": "started", "on": "T99"}), "No worker"),
        (json!({"items": [first], "outcome": "started"}), "has to name the worker"),
        (json!({"items": [first], "outcome": "waiting", "on": first, "note": "x"}), "wait for itself"),
        (json!({"items": [first], "outcome": "waiting", "on": "T99", "note": "x"}), "No worker"),
        (json!({"items": [first], "outcome": "waiting", "user_words": "leave the website for now", "note": "x"}), "aren't the user's own words"),
        (json!({"items": [first], "outcome": "done", "on": format!("T{}", w.web.number), "note": "x"}), "isn't finished"),
        (json!({"items": [first], "outcome": "fine"}), "No outcome"),
        (json!({"items": ["step-nothing"], "outcome": "done", "note": "x"}), "isn't an open item"),
    ] {
        let said = w.settle(answer).await;
        assert!(said.contains("NOT accepted") && said.contains(refusal), "{said}");
    }
    assert!(w.settle(json!({"items": [next], "outcome": "waiting", "on": first, "note": "needs the accounts"})).await.contains(&format!("Still without an outcome: {first}.")));
    assert!(w.settle(json!({"items": [first], "outcome": "waiting", "on": next, "note": "x"})).await.contains("already waits for"));
    w.end(&due, Ok(Used::default())).await;
    assert_eq!(w.due().await, [first.clone()]);

    // A worker that exists and runs.
    let due = w.open().await;
    let said = w.settle(json!({"items": [first], "outcome": "started", "on": format!("T{}", w.web.number)})).await;
    assert!(said.contains("Every item on the page has an outcome"), "{said}");
    w.end(&due, Ok(Used::default())).await;
    assert!(w.due().await.is_empty());
    // Nothing is open, so no model is asked. There is none here: asking would fail.
    check(&w.st, &w.sink, &w.p, "test").await.unwrap();
    assert!(live(&w.st, &w.p.id, |l| l.good > 0 && l.trouble.is_none()));

    // It never showed a sign of life.
    w.earlier(50);
    w.set("UPDATE autopilot_actions SET created_at=1 WHERE thread_id=?1", &w.web);
    let f = w.look().await;
    assert!(f.due()[0].1.contains("no sign of life since"), "{:?}", f.due());
    // It does now, and finishes: the step is open again, and only the worker can show that it is done.
    w.a_sign(&w.web, now_ms());
    assert!(w.due().await.is_empty());
    w.set("UPDATE threads SET status='done' WHERE id=?1", &w.web);
    assert_eq!(w.due().await, [first.clone()]);
    w.open().await;
    w.settle(json!({"items": [first], "outcome": "done", "on": format!("T{}", w.web.number), "note": "merged"})).await;
    assert_eq!(w.due().await, [next], "what waited for it is next");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reason_in_words_is_judged_again_and_a_question_waits_for_its_answer() {
    let w = world().await;
    let a = w.part("Phase 1", None, "");
    let key = format!("step-{}", &a.replace('-', "")[..8]);
    w.open().await;
    w.settle(json!({"items": [key], "outcome": "waiting", "note": "later"})).await;
    assert!(w.due().await.is_empty());
    w.earlier(31);
    assert_eq!(w.due().await, [key.clone()], "there is room for more work");
    w.settle(json!({"items": [key], "outcome": "waiting", "note": "later"})).await;
    w.earlier(1);
    live(&w.st, &w.p.id, |l| l.page.clear());
    wanted(&w.st, &w.p.id);
    assert_eq!(w.due().await, [key.clone()], "a worker ended");

    w.open().await;
    let ask = json!({"items": [key], "outcome": "ask_user", "question": "Web or app first?", "options": ["Web", "App"]});
    w.settle(ask.clone()).await;
    w.settle(ask).await;
    let d = w.st.store.project_decisions(&w.p.id, true).unwrap();
    assert_eq!(d.len(), 1, "asked once");
    w.earlier(3000);
    assert!(w.due().await.is_empty(), "it waits as long as it takes");
    w.st.store.answer_decision(&d[0].id, "Web").unwrap();
    assert!(w.look().await.due()[0].1.contains("\"Web\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_whose_new_session_was_refused_is_an_item_within_minutes() {
    let w = world().await;
    assert!(w.due().await.is_empty());
    web_watch::unconfirmed(&w.st.store, &w.web.id).unwrap(); // creates the table
    let at = now_ms() - 6 * MINUTE;
    w.set("UPDATE autopilot_actions SET created_at=1 WHERE thread_id=?1", &w.web);
    w.st.store.conn().execute("INSERT INTO web_restarts(thread_id,turn,sha,session,account_id,at,outcome) VALUES(?1,5,'','s',?2,?3,'unsure')", params![w.web.id, w.web.account_id, at]).unwrap();
    note(&w.st, &w.sink, &w.web.id, "Council asked Claude for a fresh session but got no confirmation: status code 403");
    let key = format!("T{}", w.web.number);
    let f = w.look().await;
    let i = f.item(&key).expect("an item");
    assert!(i.facts.contains("never confirmed") && i.facts.contains("403"), "{}", i.facts);
    // Saying that it runs doesn't make it so.
    w.open().await;
    for a in [json!({"items": [key], "outcome": "started", "on": key}), json!({"items": [key], "outcome": "done", "note": "ok"})] {
        assert!(w.settle(a).await.contains("NOT accepted"));
    }
    w.a_sign(&w.web, now_ms());
    assert!(w.due().await.is_empty(), "it did start after all");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_ended_its_turn_is_an_item_soon() {
    let w = world().await;
    let key = format!("T{}", w.web.number);
    let ended = |ago: i64| {
        w.set("DELETE FROM autopilot_actions WHERE thread_id=?1 AND action='turn-end'", &w.web);
        w.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,'e','turn-end',?2,?3,1)",
            params![w.web.id, json!({"turn": 99, "state": "failed rate_limit", "uncommitted": false}).to_string(), now_ms() - ago * MINUTE]).unwrap();
    };
    w.set("UPDATE autopilot_actions SET created_at=1 WHERE thread_id=?1", &w.web);
    w.set("UPDATE threads SET started_at=1 WHERE id=?1", &w.web);
    w.set("UPDATE thread_items SET created_at=1 WHERE thread_id=?1", &w.web);
    ended(5);
    assert!(w.due().await.is_empty(), "Council may still get it going");
    ended(12);
    assert_eq!(w.due().await, [key]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_hears_of_it_when_checks_dont_settle_an_item_or_dont_end() {
    let w = world().await;
    w.part("Phase 1", None, "");
    for n in 1..=3 {
        let due = w.open().await;
        assert_eq!(w.said("don't get this going"), 0);
        w.end(&due, Ok(Used::default())).await;
        assert_eq!(live(&w.st, &w.p.id, |l| (l.good, l.trouble.is_some())), (0, true), "check {n} doesn't count as done");
    }
    assert_eq!(w.said("don't get this going"), 1);
    let due = w.open().await;
    w.end(&due, Ok(Used::default())).await;
    assert_eq!(w.said("don't get this going"), 1, "not again at once");

    // A session that couldn't run says nothing about the work, but the checks are what is broken then.
    let tries = || w.st.store.conn().query_row("SELECT tries FROM round_items", [], |r| r.get::<_, i64>(0)).unwrap();
    let before = tries();
    let due = w.open().await;
    w.end(&due, Err(anyhow::anyhow!("every account is out of usage"))).await;
    assert_eq!(tries(), before);
    let now = std::cell::Cell::new(now_ms());
    let pass = |minutes: i64| for _ in 0..minutes { now.set(now.get() + MINUTE); watch(&w.st, &w.sink, &w.p, now.get()); };
    pass(15);
    assert_eq!(w.said("hasn't come to an end"), 0);
    pass(10);
    assert_eq!((w.said("hasn't come to an end"), w.said("out of usage")), (1, 1));
    pass(60);
    assert_eq!(w.said("hasn't come to an end"), 1);
    live(&w.st, &w.p.id, |l| l.good = now.get());
    pass(1);
    assert_eq!(w.said("checks work again"), 1);
    // A paused project gets none, and nobody is told.
    w.st.settings.write().unwrap().heartbeat_minutes = 0;
    pass(600);
    assert_eq!(w.said("hasn't come to an end"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chat_and_its_check_dont_start_the_same_work() {
    let w = world().await;
    let phase = w.part("Phase 1", None, "");
    w.part("1.1 Website", Some(&phase), "");
    let due = w.open().await;
    let task = |title: &str| json!({"title": title, "task": "Do the thing", "visual": false, "backend": "claude", "cloud": true, "files": [title]});
    let chat = Grant { owner: Owner::Coordinator, project_id: w.p.id.clone(), thread_id: w.seat.id.clone() };

    // The chat started something after the page was written: the check hears of it before it starts anything.
    let first: Value = serde_json::from_str(&tools::call(&w.st, &chat, "spawn_worker", &task("site")).await.unwrap()).unwrap();
    let refused = w.tool("spawn_worker", task("website")).await.unwrap_err().to_string();
    assert!(refused.contains("Nothing was started") && refused.contains(&format!("T{}", first["number"])), "{refused}");
    let second: Value = serde_json::from_str(&w.tool("spawn_worker", task("reports")).await.unwrap()).unwrap();

    // The chat starts several at once, but the check waits for them.
    let (one, two) = (chat_starts(&w.p.id).await, chat_starts(&w.p.id).await);
    assert!(starts(&w.p.id).try_write().is_err());
    drop((one, two));

    // The chat isn't woken for what its check did, but hears of it before it starts anything itself.
    assert!(!coordinator::has_notes(&w.st, &w.p.id));
    let refused = tools::call(&w.st, &chat, "spawn_worker", &task("bug reports")).await.unwrap_err().to_string();
    assert!(refused.contains("Nothing was started"), "{refused}");
    let told = coordinator::take_for_tool(&w.st, &w.sink, &w.seat.id).unwrap();
    assert!(told.contains(&format!("{DID} started T{}", second["number"])), "{told}");
    tools::call(&w.st, &chat, "spawn_worker", &task("other")).await.unwrap();

    w.end(&due, Ok(Used::default())).await;
    assert_eq!(w.said(&format!("regular check started T{}", second["number"])), 1, "the user sees it in the project chat");
    assert!(w.tool("list_workers", json!({})).await.unwrap_err().to_string().contains("over"), "no tool works after the check");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_wrote_needs_an_outcome_too() {
    let w = world().await;
    let it = w.st.store.add_item(&w.seat.id, "user", "You", "please fix the ferry", None, None, None).unwrap();
    assert_eq!(w.due().await, ["asks"]);
    w.open().await;
    w.settle(json!({"items": ["asks"], "outcome": "waiting", "user_words": "fix the ferry", "note": "x"})).await;
    assert!(w.due().await.is_empty());
    w.settle(json!({"items": ["asks"], "outcome": "done", "note": "T1 does it"})).await;
    assert!(w.due().await.is_empty());
    w.st.store.conn().execute("UPDATE thread_items SET created_at=created_at-1000 WHERE id=?1", [&it.id]).unwrap();
    w.st.store.add_item(&w.seat.id, "user", "You", "and the bridge", None, None, None).unwrap();
    assert_eq!(w.due().await, ["asks"], "something new");
}

#[test]
fn tokens_are_read_from_either_program() {
    let mut u = Used::default();
    usage(r#"{"type":"assistant","message":{"usage":{"input_tokens":9}}}"#, &mut u);
    usage(r#"{"type":"result","usage":{"input_tokens":10,"cache_creation_input_tokens":200,"cache_read_input_tokens":3000,"output_tokens":40}}"#, &mut u);
    assert_eq!((u.input, u.cached, u.output), (3210, 3000, 40));
    let mut u = Used::default();
    for _ in 0..2 { usage(r#"{"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":7}}"#, &mut u); }
    assert_eq!((u.input, u.cached, u.output), (200, 120, 14));
}

#[test]
fn a_check_has_no_tool_that_waits_for_the_user_or_touches_files() {
    let names: Vec<String> = list().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names.len(), TOOLS.len() + 2, "{names:?}");
    for no in ["ask_user", "open_pr", "change_settings", "pause_project", "github_issue_update", "approve_worker_request"] { assert!(!names.iter().any(|n| n == no)); }
    assert!(ACTS.iter().all(|a| TOOLS.contains(a)));
}

/// It acts as the coordinator, so it is bound by all that the user wrote for it, however long.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_gets_every_rule_of_the_user() {
    let mut w = world().await;
    w.st.settings.write().unwrap().coordinator_rules = format!("{}Never start cloud work at night.", "x ".repeat(6000));
    w.p.coordinator_rules = "Hold the website.".into();
    w.p.instructions = format!("{}Keep saves safe.", "y ".repeat(6000));
    w.p.coordinator_prompt = "You lead {project}. {instructions} At most {cap} workers.".into();
    let s = system(&w.st, &w.p);
    for rule in ["Never start cloud work at night.", "Hold the website.", "Keep saves safe.", &format!("At most {} workers.", w.st.settings().max_workers)] { assert!(s.contains(rule), "{rule}"); }
    assert!(!s.contains("{instructions}"));
}

/// One push was told again after every start of Council.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_is_news_once() {
    let w = world().await;
    assert!(autopilot::announce(&w.st.store, &w.seat.id, "abc").unwrap());
    assert!(!autopilot::announce(&w.st.store, &w.seat.id, "abc").unwrap());
    assert!(autopilot::announce(&w.st.store, &w.seat.id, "abd").unwrap());
}

#[test]
fn phases_are_told_from_other_parts() {
    for yes in ["Phase 1 — We can meet", "phase 2: x", "Milestone 3", "Stage 1.2"] { assert!(is_phase(yes), "{yes}"); }
    for no in ["Phases", "Website", "Phase one", "The phase 1"] { assert!(!is_phase(no), "{no}"); }
}

#[path = "rounds_replay.rs"]
mod replay;
#[path = "rounds_review.rs"]
mod review;

/// Claude refuses web sessions on the only Claude account: that is no room for cloud work, and the page says why.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_that_claude_refuses_is_no_room() {
    let w = world().await;
    let account = w.web.account_id.clone().unwrap();
    w.st.settings.write().unwrap().max_workers = 0;
    w.st.settings.write().unwrap().cloud_first = true;
    w.st.store.conn().execute("DELETE FROM accounts WHERE id<>?1", [&account]).unwrap();
    let seen = || { let (room, lines) = rooms(&w.st, &w.p, &[]).unwrap(); (room, lines.concat().contains("CLAUDE REFUSES")) };
    assert_eq!(seen(), (true, false));
    web_refusal::record(&w.st.store, &account, 403).unwrap();
    assert_eq!(seen(), (false, true));
    // The hold is over.
    w.st.store.conn().execute("UPDATE web_refusals SET until=1", []).unwrap();
    assert_eq!(seen(), (true, false));
}
