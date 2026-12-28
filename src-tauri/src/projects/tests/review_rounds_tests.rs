//! Reports on every route a verdict can take: this computer, Codex cloud and Claude on the web.
use super::cloud_autopilot_tests::{claude_fixture, completed_turn, enable_handoffs, launch_settled, reviewers};
use super::review_routing_tests::*;
use super::*;
use crate::projects::review_rounds::fixture;
use serde_json::Value;
use std::fs;

const ROUTES: [&str; 3] = ["local", "codex", "web"];

/// One review of a pushed cloud worker, started the way the coordinator starts it.
struct Review {
    d: tempfile::TempDir,
    st: Arc<AppState>,
    t: Thread,
    r: Thread,
    head: String,
    route: &'static str,
    turn: std::cell::Cell<i64>,
}

/// The stand-in launcher ends in the background; the task has its name as after a real launch.
async fn named(st: &AppState, r: &Thread) {
    launch_settled(st, r).await;
    if st.store.thread(&r.id).unwrap().session_id.is_none() {
        let _ = st.store.begin_cloud_dispatch(&r.id);
        st.store.pin_codex_session(&r.id, r.generation, &format!("cloud-{}", &r.id[..8])).unwrap();
    }
}

async fn start(route: &'static str) -> Review {
    start_on(route, "Review it", |_, _, _| ()).await
}

/// `before` changes the worker or its repository before the review starts.
async fn start_on(route: &'static str, task: &str, before: impl FnOnce(&tempfile::TempDir, &AppState, &Thread)) -> Review {
    let (d, st, t, head) = pushed().await;
    before(&d, &st, &t);
    let r = if route == "local" {
        spawn(&st, &t, json!({"title":"Review","task":task,"backend":"claude","permission_profile":"read_only","cloud":false,"start_from_branch":"codex/work","review_of":t.id,"task_kind":"review"})).await.unwrap().0
    } else {
        web(&d, &st, &head);
        if route == "web" {
            weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        }
        spawn(&st, &t, review(&t, json!({"task":task}))).await.unwrap().0
    };
    assert_eq!((r.cloud, r.backend.as_str()), (route != "local", if route == "codex" { "codex" } else { "claude" }), "{route}");
    if route == "codex" {
        named(&st, &r).await;
    }
    Review { d, st, t, r, head, route, turn: Default::default() }
}

impl Review {
    async fn report(&self, word: &str, summary: &str) -> Value {
        fixture::report(&fixture::round(&self.st, &self.r.id, &self.t.id, &self.head).await.unwrap().spec, word, summary)
    }

    /// Hand in a verdict on `sha`, and return what the reviewer is told if it doesn't count.
    async fn answer(&self, word: &str, sha: &str, summary: &str, report: Option<&Value>) -> Option<String> {
        let block = report.map(|r| format!("```council-review\n{r}\n```")).unwrap_or_default();
        self.hand_in(word == "PASS", sha, summary, report, &format!("{summary}\n{block}\nCOUNCIL_VERDICT: {word} {sha}")).await
    }

    /// As `answer`, with the whole message of a cloud reviewer.
    async fn hand_in(&self, passed: bool, sha: &str, summary: &str, report: Option<&Value>, message: &str) -> Option<String> {
        let n = self.turn.get();
        self.turn.set(n + 1);
        match self.route {
            "local" => {
                let g = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: self.r.id.clone(), project_id: self.t.project_id.clone() };
                let mut args = json!({"id": self.t.id, "expected_sha": sha, "passed": passed, "summary": summary});
                if let Some(r) = report {
                    args["report"] = r.clone();
                }
                return crate::mcp::tools::call(&self.st, &g, "record_review", &args).await.err().map(|e| e.to_string());
            }
            "codex" => {
                launch_settled(&self.st, &self.r).await;
                self.st.store.add_item(&self.r.id, "assistant", "Codex", message, None, None, None).unwrap();
                completed_turn(&self.st, &self.r);
            }
            _ => commit(&self.d, self.r.branch.as_deref().unwrap(), &format!("{:040x}", n + 1), &match message.rsplit_once("\nCOUNCIL_VERDICT:") {
                Some((text, verdict)) => format!("Review\n\n{text}\n{}\nCOUNCIL_VERDICT:{verdict}", claude_cloud::done_line(&self.r, n)),
                None => format!("Review\n\n{message}\n{}", claude_cloud::done_line(&self.r, n)),
            }),
        }
        let told = || self.st.store.items(&self.r.id, None).unwrap().into_iter().filter(|i| i.kind == "user" && i.label == "Council").map(|i| i.text).collect::<Vec<_>>();
        let before = told().len();
        autopilot::advance(&self.st, &self.st.sink(), &self.r.id).await;
        if self.route == "codex" {
            launch_settled(&self.st, &self.r).await;
        }
        told().into_iter().nth(before)
    }

    fn verdicts(&self) -> Vec<String> {
        verdicts(&self.st, &self.t).into_iter().map(|(v, _)| v).collect()
    }

    /// The worker was asked for nothing, and nothing may be published.
    async fn counts_for_nothing(&self, case: &str) {
        assert!(self.verdicts().is_empty(), "{case}");
        assert!(review_gate(&self.st, &self.t).await.is_err(), "{case}");
        assert!(!autopilot::history(&self.st, &self.t.id).unwrap().iter().any(|c| c.action == "correct"), "{case}");
        assert!(!texts(&self.st, &self.t.id).iter().any(|x| x.contains("independent review of your commit")), "{case}");
    }

    async fn end(self) {
        stop_and_wait(&self.st, &self.r.id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_brief_holds_the_checklist_on_every_route() {
    for route in ROUTES {
        let v = start(route).await;
        for part in ["Review it", "Take inventory first", "[REQ-1]", "[upgrades]", "data_damage", v.head.as_str(), "\nReview round: "] {
            assert!(v.r.task.contains(part), "{route}: {part} in {}", v.r.task);
        }
        assert_eq!(v.r.task.contains("```council-review"), route != "local");
        v.end().await;
    }
}

/// The project's instructions and the house rules reach every reviewer. What leaves this computer
/// holds no private folder.
#[tokio::test(flavor = "multi_thread")]
async fn the_users_instructions_reach_every_reviewer() {
    for route in ROUTES {
        let v = start(route).await;
        let mut p = v.st.store.project(&v.t.project_id).unwrap();
        p.instructions = "Test in /home/ana/council-test only. Never lower a limit.".into();
        let rules = "\nHouse rules:\nWrite plain English.\n";
        let brief = if route == "local" { super::super::brief(&p, &v.r, PermissionProfile::ReadOnly, rules) } else { cloud::brief(&p, &v.r, rules).unwrap() };
        assert!(brief.contains("Never lower a limit.") && brief.contains("Write plain English."), "{route}: {brief}");
        assert_eq!(brief.contains("/home/ana"), route == "local", "{route}");
        v.end().await;
    }
}

/// Omissions, fake completion, contradictions, missing evidence and no report at all: none passes or
/// fails anything, the reviewer is told exactly what is missing, and its complete report then counts.
#[tokio::test(flavor = "multi_thread")]
async fn a_report_that_is_not_complete_counts_for_nothing() {
    for route in ROUTES {
        for case in ["omission", "fake", "contradiction", "evidence", "preflight", "skipped", "red", "same_finding", "not_applicable", "none"] {
            let name = format!("{route}, {case}");
            let v = start(route).await;
            let mut report = v.report("PASS", "").await;
            let (mut word, want) = ("PASS", match case {
                "omission" => { report["checks"].as_array_mut().unwrap().retain(|e| e["id"] != "upgrades"); "Not covered: upgrades" }
                "fake" => { for e in report["checks"].as_array_mut().unwrap() { e["evidence"] = json!("Looks good"); } "without saying what was seen: REQ-1" }
                "contradiction" => "The report's verdict is",
                "evidence" => { report["proof"] = json!({}); "The proof lists no run" }
                "preflight" => { report["proof"]["runs"] = json!([{"command": "python3 scripts/proof.py --check", "result": "passed", "exit_code": 0, "summary": "All 9 tools are there"}]); "really ran" }
                "skipped" => { report["proof"]["runs"][0]["summary"] = json!("0 passed, 12 skipped"); "No test passed" }
                "red" => { report["proof"]["runs"][0]["summary"] = json!("11 passed, 1 failed"); "tells of a failure" }
                // Another spelling of a number is no second finding.
                "same_finding" => {
                    report = v.report("FAIL", "Old settings are lost").await;
                    let mut again = report["findings"][0].clone();
                    again["id"] = json!("R01");
                    report["findings"].as_array_mut().unwrap().push(again);
                    "Finding R01: write an earlier finding's number exactly"
                }
                // A problem with something that doesn't apply charges nobody.
                "not_applicable" => {
                    report = v.report("FAIL", "Old settings are lost").await;
                    report["findings"][0]["check"] = json!("upgrades");
                    let e = report["checks"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == "upgrades").unwrap();
                    *e = json!({"id": "upgrades", "status": "not_applicable", "reason": "Nothing is saved by this change"});
                    "F1 contradicts upgrades"
                }
                _ => "report",
            });
            if matches!(case, "contradiction" | "not_applicable" | "same_finding") { word = "FAIL"; }
            let told = v.answer(word, &v.head, "All good.", (case != "none").then_some(&report)).await.unwrap_or_else(|| panic!("{name}: nobody told the reviewer"));
            assert!(told.contains(want) && told.contains("doesn't count"), "{name}: {told}");
            v.counts_for_nothing(&name).await;
            let saved = fixture::saved(&v.st.store, &v.t.id);
            assert_eq!((saved.len(), saved[0].0.as_str(), saved[0].1.as_str()), (1, "incomplete", word), "{name}");
            // The same reviewer completes it.
            let report = v.report("PASS", "").await;
            assert_eq!(v.answer("PASS", &v.head, "All of it now.", Some(&report)).await, None, "{name}");
            assert_eq!(v.verdicts(), ["passed"], "{name}");
            review_gate(&v.st, &v.t).await.unwrap();
            v.end().await;
        }
    }
}

/// Several planted problems reach the worker's record together, whole, each with a lasting number.
/// Follow-ups alone pass and stay visible.
#[tokio::test(flavor = "multi_thread")]
async fn all_findings_are_recorded_at_once_with_their_numbers() {
    for route in ROUTES {
        let v = start(route).await;
        let mut report = v.report("FAIL", "Panics on empty input").await;
        let first = report["findings"][0].clone();
        let long = format!("Loses the last line of {} and more", "a very long file name ".repeat(250));
        for (id, title, kind, severity) in [("F2", long.as_str(), "data_damage", "blocking"), ("F3", "Old settings aren't read", "broken_upgrade", "blocking"), ("F4", "Rename this helper", "other", "follow_up")] {
            let mut f = first.clone();
            f["id"] = json!(id);
            f["title"] = json!(title);
            f["kind"] = json!(kind);
            f["severity"] = json!(severity);
            f["locations"] = json!(["src/a.rs:1", "src/b.rs:2"]);
            report["findings"].as_array_mut().unwrap().push(f);
        }
        assert_eq!(v.answer("FAIL", &v.head, "Three problems.", Some(&report)).await, None, "{route}");
        let item = v.st.store.items(&v.t.id, None).unwrap().into_iter().find(|i| i.kind == "review").unwrap();
        for part in ["R1 [broken_feature] Panics", "R2 [data_damage]", long.as_str(), "R3 [broken_upgrade]", "Follow-ups, not required now:\nR4 [other]", "src/a.rs:1; src/b.rs:2"] {
            assert!(item.text.contains(part), "{route}: {part}");
        }
        let data = item.data.unwrap();
        assert_eq!((&data["report"]["follow_ups"], &data["expected_sha"]), (&json!(1), &json!(v.head)));
        // Read back whole.
        let g = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: v.t.project_id.clone(), thread_id: "fixture".into() };
        let all: Value = serde_json::from_str(&crate::mcp::tools::call(&v.st, &g, "review_reports", &json!({"id": v.t.id})).await.unwrap()).unwrap();
        assert_eq!(all["reports"][0]["report"]["checks"], report["checks"], "{route}");
        assert_eq!(all["findings"].as_array().unwrap().len(), 4);
        v.end().await;

        let v = start(route).await;
        let mut report = v.report("PASS", "").await;
        let mut f = first.clone();
        f["severity"] = json!("follow_up");
        f["kind"] = json!("other");
        report["findings"] = json!([f]);
        assert_eq!(v.answer("PASS", &v.head, "One note.", Some(&report)).await, None);
        assert_eq!(v.verdicts(), ["passed"], "{route}");
        let approval = review_gate(&v.st, &v.t).await.unwrap();
        assert!(approval.review.text.contains("Follow-ups, not required now:\nR1 [other]"));
        v.end().await;
    }
}

/// A complete report for a commit the worker has replaced is kept, and counts for nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_report_on_a_replaced_commit_does_not_count() {
    for route in ROUTES {
        let v = start(route).await;
        let report = v.report("PASS", "").await;
        let moved = "4".repeat(40);
        fs::write(v.d.path().join("head"), &moved).unwrap();
        if route != "local" {
            commit(&v.d, "codex/work", &moved, "more");
        }
        v.answer("PASS", &v.head, "All good.", Some(&report)).await;
        v.counts_for_nothing(route).await;
        let saved = fixture::saved(&v.st.store, &v.t.id);
        assert_eq!((saved.len(), saved[0].0.as_str()), (1, "refused"), "{route}: {saved:?}");
        // Naming the new commit with the old report doesn't help.
        v.answer("PASS", &moved, "All good.", Some(&report)).await;
        v.counts_for_nothing(route).await;
        v.end().await;
    }
}

/// A missing tool is neither a pass nor a failure of the commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_review_is_kept_apart_from_a_failure() {
    for route in ROUTES {
        let v = start(route).await;
        v.st.store.create_thread_kind(&v.t.project_id, "Coordinator", "-", "claude", v.r.account_id.as_deref().unwrap(), None, "read_only", "user", "coordinator").unwrap();
        let report = v.report("BLOCKED", "libwebkit isn't installed").await;
        assert_eq!(v.answer("BLOCKED", &v.head, "Read all of it.", Some(&report)).await, None, "{route}");
        v.counts_for_nothing(route).await;
        assert!(autopilot::history(&v.st, &v.t.id).unwrap().iter().any(|c| c.action == format!("blocked:{}", v.r.id) && c.detail.as_deref().unwrap().contains("libwebkit")), "{route}");
        assert!(v.st.store.coordinator_notes().unwrap().iter().any(|n| n.text.contains("neither passed nor failed") && n.text.contains("libwebkit")), "{route}");
        assert_eq!(fixture::saved(&v.st.store, &v.t.id)[0].0, "complete");
        v.end().await;
    }
}

/// A review that was under way at the update ends as it was told to, without a report.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_from_before_reports_still_counts() {
    for route in ROUTES {
        for word in ["PASS", "FAIL"] {
            let v = start(route).await;
            fixture::legacy(&v.st.store, &v.r.id, &v.t.id);
            assert_eq!(v.answer(word, &v.head, "Read it all.", None).await, None, "{route}");
            assert_eq!(v.verdicts(), [if word == "PASS" { "passed" } else { "failed" }], "{route}");
            assert_eq!(review_gate(&v.st, &v.t).await.is_ok(), word == "PASS");
            assert!(fixture::saved(&v.st.store, &v.t.id).is_empty());
            // That was its one verdict: the next needs a report, also for the same commit.
            assert!(!crate::projects::review_rounds::is_legacy(&v.st.store, &v.r.id), "{route}");
            if route == "local" {
                let other = if word == "PASS" { "FAIL" } else { "PASS" };
                assert!(v.answer(other, &v.head, "Read it again.", None).await.is_some());
                assert_eq!(v.verdicts().len(), 1);
            }
            v.end().await;
        }
    }
}

/// What the user decides while the review runs is judged too: the old choice doesn't fail the work, and
/// the new one has to be looked at.
#[tokio::test(flavor = "multi_thread")]
async fn a_decision_during_the_review_joins_the_checklist() {
    for route in ROUTES {
        let v = start(route).await;
        let old = v.report("PASS", "").await;
        let ask = |answer: &str| {
            let d = v.st.store.add_decision(&v.t.project_id, &v.t.id, "Worker", "Which red?", &["Dark".into(), "Bright".into()], None).unwrap();
            v.st.store.answer_decision(&d.id, answer).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        };
        ask("Dark");
        ask("Either is fine");
        let told = v.answer("PASS", &v.head, "All good.", Some(&old)).await.unwrap();
        assert!(told.contains("DEC-2 is new") && told.contains("Either is fine") && !told.contains("DEC-1 is new"), "{route}: {told}");
        v.counts_for_nothing(route).await;
        let mut fail = v.report("FAIL", "The button isn't dark").await;
        fail["findings"][0]["check"] = json!("DEC-1");
        if route == "local" {
            let told = v.answer("FAIL", &v.head, "Not dark.", Some(&fail)).await.unwrap();
            assert!(told.contains("the user replaced with DEC-2"), "{told}");
            v.counts_for_nothing(route).await;
        }
        let now = v.report("PASS", "").await;
        assert_eq!(v.answer("PASS", &v.head, "All good.", Some(&now)).await, None, "{route}");
        assert_eq!(v.verdicts(), ["passed"], "{route}");
        v.end().await;
    }
}

/// An unfinished report that says something must change holds a commit that had passed, until a
/// complete review settles it.
#[tokio::test(flavor = "multi_thread")]
async fn an_unfinished_failure_holds_what_had_passed() {
    for word in ["FAIL", "PASS"] {
        let v = start("local").await;
        let pass = v.report("PASS", "").await;
        assert_eq!(v.answer("PASS", &v.head, "All good.", Some(&pass)).await, None);
        review_gate(&v.st, &v.t).await.unwrap();
        // Unfinished, or a pass that names something that must change.
        let mut fail = v.report("FAIL", "Loses the last line").await;
        fail["verdict"] = json!(word);
        if word == "FAIL" {
            fail["checks"].as_array_mut().unwrap().pop();
        }
        assert!(v.answer(word, &v.head, "Broken.", Some(&fail)).await.is_some());
        assert_eq!(v.verdicts(), ["passed"], "nothing is recorded");
        let e = review_gate(&v.st, &v.t).await.err().unwrap().to_string();
        assert!(e.contains("must change"), "{e}");
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(v.answer("PASS", &v.head, "It was a mistake.", Some(&pass)).await, None);
        review_gate(&v.st, &v.t).await.unwrap();
        v.end().await;
    }
}

/// The second seat has no task with a checklist: it asks for one.
#[tokio::test(flavor = "multi_thread")]
async fn a_reviewer_without_a_checklist_can_ask_for_it() {
    let v = start("local").await;
    let seat = v.st.store.create_thread_kind(&v.t.project_id, "Reviewer", "-", "claude", v.r.account_id.as_deref().unwrap(), None, "read_only", "user", "reviewer").unwrap();
    let g = crate::mcp::Grant { owner: crate::mcp::Owner::Reviewer, thread_id: seat.id.clone(), project_id: v.t.project_id.clone() };
    let args = json!({"id": v.t.id, "expected_sha": v.head});
    let text = crate::mcp::tools::call(&v.st, &g, "review_checklist", &args).await.unwrap();
    assert!(text.contains("[REQ-1]") && text.contains("record_review"), "{text}");
    let e = crate::mcp::tools::call(&v.st, &g, "record_review", &json!({"id": v.t.id, "expected_sha": v.head, "passed": true, "summary": "Fine"})).await.unwrap_err().to_string();
    assert!(e.contains("review_checklist"), "{e}");
    fixture::record(&v.st, &g, &json!({"id": v.t.id, "expected_sha": v.head, "passed": true, "summary": "Fine"})).await.unwrap();
    assert_eq!(v.verdicts(), ["passed"]);
    // Not for the author, nor for a worker that may edit.
    let own = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: v.t.id.clone(), project_id: v.t.project_id.clone() };
    assert!(crate::mcp::tools::call(&v.st, &own, "review_checklist", &args).await.is_err());
    v.end().await;
}

/// Council's own reviewer never completes its report: the worker isn't charged, and the next reviewer
/// starts with what the first one left.
#[tokio::test(flavor = "multi_thread")]
async fn an_unfinished_review_is_left_to_the_next_reviewer() {
    let (d, st, sink, t) = claude_fixture().await;
    let head = "c".repeat(40);
    fs::write(d.path().join("head"), &head).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
    enable_handoffs(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    let first = reviewers(&st, &t).remove(0);
    let mut fail = fixture::report(&fixture::round(&st, &first.id, &t.id, &head).await.unwrap().spec, "FAIL", "Loses the last line");
    fail["checks"].as_array_mut().unwrap().retain(|e| e["id"] != "rules");
    for turn in 0..3 {
        named(&st, &first).await;
        if turn < 2 {
            st.store.add_item(&first.id, "assistant", "Codex", &format!("Broken.\n```council-review\n{fail}\n```\nCOUNCIL_VERDICT: FAIL {head}"), None, None, None).unwrap();
        }
        completed_turn(&st, &first);
        std::thread::sleep(Duration::from_millis(2));
        // The stand-in launcher doesn't deliver what Council says to it.
        st.store.conn().execute("UPDATE thread_items SET status='delivered' WHERE thread_id=?1 AND kind='user'", [&first.id]).unwrap();
        st.store.conn().execute("UPDATE threads SET updated_at=?2 WHERE id=?1", rusqlite::params![first.id, crate::store::now_ms()]).unwrap();
        autopilot::advance(&st, &sink, &first.id).await;
    }
    let all = reviewers(&st, &t);
    assert_eq!(all.len(), 2, "{:?} {:?}", autopilot::history(&st, &t.id), autopilot::history(&st, &first.id));
    let history = autopilot::history(&st, &t.id).unwrap();
    assert!(!history.iter().any(|c| c.action == "correct" || c.action == "escalate"), "{history:?}");
    let next = all.into_iter().find(|r| r.id != first.id).unwrap();
    for part in ["didn't finish", "It had covered: REQ-1", "U1 [broken_feature] Loses the last line", "nobody confirmed"] {
        assert!(next.task.contains(part), "{part}: {}", next.task);
    }
    assert!(texts(&st, &first.id).iter().any(|x| x.contains("Not covered: rules")));
    // Its complete report settles the commit: the finding wasn't right.
    named(&st, &next).await;
    let text = fixture::message(&st, &next.id, &t.id, "PASS", &head, "All good.").await;
    st.store.add_item(&next.id, "assistant", "Codex", &text, None, None, None).unwrap();
    completed_turn(&st, &next);
    autopilot::advance(&st, &sink, &next.id).await;
    super::cloud_autopilot_tests::eventually("the worker to be done", || st.store.thread(&t.id).unwrap().status == "done").await;
}

/// Any text works in an assignment, and the worker's acceptance criteria are items too.
#[tokio::test(flavor = "multi_thread")]
async fn every_requirement_is_in_the_brief_in_any_script() {
    for route in ROUTES {
        let v = start_on(route, "Review it — carefully", |_, st, t| {
            st.store.conn().execute("UPDATE threads SET task='Fix — save. Handle café input. É too 🚀. Done' WHERE id=?1", [&t.id]).unwrap();
            st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,?2)", [&t.id, &json!({"acceptance": ["Old files still open", "The password = demo-value login works"]}).to_string()]).unwrap();
        }).await;
        for part in ["[REQ-1] Fix — save.", "[REQ-2] Handle café input.", "[ACC-1] Old files still open", "[ACC-2] The password ="] {
            assert!(v.r.task.contains(part), "{route}: {part} in {}", v.r.task);
        }
        assert_eq!(v.r.task.contains("demo-value"), route == "local", "{route}");
        let mut report = v.report("PASS", "").await;
        report["checks"].as_array_mut().unwrap().retain(|e| e["id"] != "ACC-1");
        assert!(v.answer("PASS", &v.head, "All good.", Some(&report)).await.unwrap().contains("Not covered: ACC-1"), "{route}");
        v.counts_for_nothing(route).await;
        v.end().await;
    }
}

/// The repository's own proof has to run whole, also when the commit takes it out of the rules, and
/// nothing else earns a pass.
#[tokio::test(flavor = "multi_thread")]
async fn the_repositorys_proof_is_required() {
    for route in ROUTES {
        for file in ["rules", "rules-before"] {
            let v = start_on(route, "Review it", |d, _, _| fs::write(d.path().join(file), "Prove changes with `python3 scripts/proof.py`.\n").unwrap()).await;
            assert!(v.r.task.contains("[run:python3 scripts/proof.py] from AGENTS.md"), "{route}: {}", v.r.task);
            let whole = v.report("PASS", "").await;
            let mut report = whole.clone();
            // A web reviewer is reminded once.
            let less = ["python3 scripts/proof.py --check", "cargo test"];
            if file == "rules-before" && route != "web" {
                // The commit took it out of the rules, and the reviewer calls that a reason.
                let mut skip = report.clone();
                *skip["checks"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == "run:python3 scripts/proof.py").unwrap() =
                    json!({"id": "run:python3 scripts/proof.py", "status": "not_applicable", "reason": "This commit removes it from the rules"});
                skip["proof"]["runs"][0]["command"] = json!("cargo check");
                let told = v.answer("PASS", &v.head, "All good.", Some(&skip)).await.unwrap();
                assert!(told.contains("Only the user can say that it isn't needed"), "{route}: {told}");
                v.counts_for_nothing(route).await;
            }
            for command in if route != "web" { &less[..] } else if file == "rules" { &less[..1] } else { &less[1..] } {
                report["proof"]["runs"][0]["command"] = json!(command);
                if route == "local" { fixture::seen(&v.st, &v.r.id, &v.head, command, "passed"); }
                let told = v.answer("PASS", &v.head, "All good.", Some(&report)).await;
                // A cloud reviewer is told once; what it is told later is another step's.
                if let Some(told) = told { assert!(told.contains("run:python3 scripts/proof.py"), "{route}: {told}"); }
                v.counts_for_nothing(route).await;
            }
            v.answer("PASS", &v.head, "All good.", Some(&whole)).await;
            assert_eq!(v.verdicts(), ["passed"], "{route}");
            v.end().await;
        }
    }
}

/// On this computer Council has the record of every run: a claim without one, or whose newest run
/// failed, isn't proof.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_pass_needs_runs_council_saw() {
    let v = start("local").await;
    let mut report = v.report("PASS", "").await;
    report["proof"]["runs"][0]["command"] = json!("cargo test --lib");
    let deny = |told: Option<String>| assert!(told.unwrap().contains("Council has no passing run of `cargo test --lib`"));
    // Its parent can have the same files. It is still another commit.
    fixture::seen(&v.st, &v.r.id, &"8".repeat(40), "cargo test --lib", "passed");
    deny(v.answer("PASS", &v.head, "All good.", Some(&report)).await);
    // Someone else's run, another tree's, and one that failed.
    fixture::seen(&v.st, &v.t.id, &v.head, "cargo test --lib", "passed");
    fixture::seen(&v.st, &v.r.id, &"9".repeat(40), "cargo test --lib", "passed");
    deny(v.answer("PASS", &v.head, "All good.", Some(&report)).await);
    fixture::seen(&v.st, &v.r.id, &v.head, "cargo test --lib", "failed");
    deny(v.answer("PASS", &v.head, "All good.", Some(&report)).await);
    v.counts_for_nothing("local").await;
    fixture::seen(&v.st, &v.r.id, &v.head, "cargo test --lib", "passed");
    assert_eq!(v.answer("PASS", &v.head, "All good.", Some(&report)).await, None);
    assert_eq!(v.verdicts(), ["passed"]);
    v.end().await;
}

/// A failure charges the worker, so what it says about runs has to be true too.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_failure_needs_the_failed_run_it_claims() {
    let v = start("local").await;
    let mut report = v.report("FAIL", "Loses the last line").await;
    report["proof"]["runs"] = json!([{"command": "cargo test --lib", "result": "failed", "exit_code": 101, "summary": "11 passed, 1 failed"}]);
    for state in ["", "passed", "error", "interrupted", "timed_out", "killed"] {
        if !state.is_empty() { fixture::seen(&v.st, &v.r.id, &v.head, "cargo test --lib", state); }
        let told = v.answer("FAIL", &v.head, "Broken.", Some(&report)).await.unwrap();
        assert!(told.contains("Council has no failed run of `cargo test --lib`"), "{state}: {told}");
        v.counts_for_nothing(state).await;
    }
    fixture::seen(&v.st, &v.r.id, &v.head, "cargo test --lib", "failed");
    assert_eq!(v.answer("FAIL", &v.head, "Broken.", Some(&report)).await, None);
    assert_eq!(v.verdicts(), ["failed"]);
    v.end().await;
}

/// A second reviewer's complete pass doesn't clear what the first one confirmed on the same commit,
/// and the first one can't drop it without a word.
#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_blocker_holds_the_commit_whoever_passes_it() {
    for route in ROUTES {
        for first in [true, false] {
            let v = start(route).await;
            let other = v.st.store.create_thread(&v.t.project_id, "Review", "Inspect", "claude", v.r.account_id.as_deref().unwrap(), None, "read_only", "user").unwrap();
            let g = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: other.id.clone(), project_id: v.t.project_id.clone() };
            let args = |passed: bool| json!({"id": v.t.id, "expected_sha": v.head, "passed": passed, "summary": "Loses the last line"});
            let pass = v.report("PASS", "").await;
            if first { fixture::record(&v.st, &g, &args(false)).await.unwrap(); }
            assert_eq!(v.answer("PASS", &v.head, "All good.", Some(&pass)).await, None, "{route}");
            if !first { fixture::record(&v.st, &g, &args(false)).await.unwrap(); }
            std::thread::sleep(Duration::from_millis(2));
            assert!(review_gate(&v.st, &v.t).await.is_err(), "{route}, {first}");
            let held = || crate::projects::review_rounds::held(&v.st.store, &v.t.id, &v.head).unwrap();
            assert!(held().unwrap().contains("R1"), "{route}, {first}");
            // The one that found it has to say what became of it.
            let mut silent = args(true);
            silent["report"] = fixture::report(&fixture::round(&v.st, &other.id, &v.t.id, &v.head).await.unwrap().spec, "PASS", "");
            silent["report"]["checks"].as_array_mut().unwrap().retain(|e| e["id"] != "R1");
            let e = crate::mcp::tools::call(&v.st, &g, "record_review", &silent).await.unwrap_err().to_string();
            assert!(e.contains("Not covered: R1"), "{route}: {e}");
            assert!(held().is_some());
            fixture::record(&v.st, &g, &args(true)).await.unwrap();
            assert!(held().is_none(), "{route}, {first}");
            review_gate(&v.st, &v.t).await.unwrap();
            v.end().await;
        }
    }
}

/// The user's rules for graphical work are part of a graphical worker's review, and of no other.
#[tokio::test(flavor = "multi_thread")]
async fn graphical_work_is_judged_by_its_rules() {
    for route in ROUTES {
        for how in ["visual", "signoff", "plain"] {
            let v = start_on(route, "Review it", |_, st, t| {
                st.settings.write().unwrap().visual_rules = "Show renders from /home/ana/renders. Prove them with `make test-renders`.".into();
                match how {
                    "visual" => { st.store.conn().execute("UPDATE threads SET visual=1 WHERE id=?1", [&t.id]).unwrap(); }
                    "signoff" => { st.store.add_item(&t.id, "signoff", "You", "Fine", None, Some("approved"), None).unwrap(); }
                    _ => {}
                }
            }).await;
            let graphical = how != "plain";
            for part in ["are the item [visual]", "Show renders from", "[run:make test-renders]"] {
                assert_eq!(v.r.task.contains(part), graphical, "{route}, {how}: {part} in {}", v.r.task);
            }
            assert_eq!(v.r.task.contains("/home/ana"), graphical && route == "local", "{route}, {how}");
            let mut report = v.report("PASS", "").await;
            if graphical {
                report["checks"].as_array_mut().unwrap().retain(|e| e["id"] != "visual");
                let told = v.answer("PASS", &v.head, "All good.", Some(&report)).await.unwrap();
                assert!(told.contains("Not covered: visual"), "{route}, {how}: {told}");
                v.counts_for_nothing(route).await;
            }
            v.end().await;
        }
    }
}

/// A cloud worker gets the findings without private details, whoever sends them. The record on this
/// computer keeps every word.
#[tokio::test(flavor = "multi_thread")]
async fn a_correction_for_a_cloud_worker_holds_no_private_details() {
    for route in ROUTES {
        let (d, st, sink, t) = claude_fixture().await;
        let head = "c".repeat(40);
        fs::write(d.path().join("head"), &head).unwrap();
        fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
        enable_handoffs(&st, &t);
        let r = st.store.create_thread(&t.project_id, "Review", "Inspect", if route == "codex" { "codex" } else { "claude" }, t.account_id.as_deref().unwrap(), None, "read_only", "user").unwrap();
        st.store.conn().execute("UPDATE threads SET cloud=?2 WHERE id=?1", rusqlite::params![r.id, route != "local"]).unwrap();
        let r = st.store.thread(&r.id).unwrap();
        let spec = fixture::round(&st, &r.id, &t.id, &head).await.unwrap().spec;
        let report = fixture::report(&spec, "FAIL", "Reads /home/ana/private.txt with password = demo-value").to_string();
        let given = crate::projects::review_rounds::Given::arguments(false, "Broken in /home/ana/work.", Some(&json!(report)));
        crate::mcp::tools::record_verdict(&st, &r, &mut st.store.thread(&t.id).unwrap(), &given, &head, &r.backend, "Reviewer").await.unwrap();
        for _ in 0..3 { autopilot::advance(&st, &sink, &t.id).await; }
        let sent = || fs::read_to_string(d.path().join("followups")).unwrap_or_default();
        super::cloud_autopilot_tests::eventually("the correction", || sent().contains("Fix the findings below")).await;
        let g = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: t.project_id.clone(), thread_id: "fixture".into() };
        crate::mcp::tools::call(&st, &g, "message_worker", &json!({"id": t.id, "text": "Again, from the review:\nBroken in /home/ana/work.\nUse /opt/tools as I said."})).await.unwrap();
        let all = sent();
        assert!(all.contains("[withheld]") && !all.contains("demo-value") && !all.contains("/home/ana") && all.contains("/opt/tools"), "{route}: {all}");
        let kept = st.store.items(&t.id, None).unwrap().into_iter().find(|i| i.kind == "review").unwrap().text;
        assert!(kept.contains("/home/ana/private.txt") && kept.contains("demo-value") && kept.contains("/home/ana/work"), "{route}: {kept}");
    }
}

/// GitHub is out of reach while a cloud verdict is read: the reviewer has answered, so it is neither
/// asked nor retired, and the same verdict counts on a later pass.
#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_that_cant_be_checked_now_is_read_again() {
    for route in ["codex", "web"] {
        for reminded in [false, true] {
            let v = start(route).await;
            let report = v.report("PASS", "").await;
            v.st.store.conn().execute("UPDATE review_rounds SET spec=json_set(spec,'$.files',NULL) WHERE target=?1", [&v.t.id]).unwrap();
            if reminded {
                v.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,'','remind',1,1)", [&v.r.id]).unwrap();
            }
            fs::write(v.d.path().join("unreachable"), "2").unwrap();
            assert_eq!(v.answer("PASS", &v.head, "All good.", Some(&report)).await, None, "{route}, {reminded}");
            for pass in 0..2 {
                v.counts_for_nothing(route).await;
                assert_ne!(v.st.store.thread(&v.r.id).unwrap().status, "done", "{route}, {reminded}, {pass}");
                let steps = autopilot::history(&v.st, &v.r.id).unwrap();
                assert!(!steps.iter().any(|c| c.action == "silent" || (c.action == "remind" && !reminded)), "{route}, {pass}: {steps:?}");
                assert!(fixture::saved(&v.st.store, &v.t.id).is_empty());
                autopilot::advance(&v.st, &v.st.sink(), &v.r.id).await;
            }
            assert_eq!(v.verdicts(), ["passed"], "{route}, {reminded}");
            v.end().await;
        }
    }
}

/// A worker with automatic corrections, and a reviewer on each route.
struct Handoff {
    _d: tempfile::TempDir,
    st: Arc<AppState>,
    t: Thread,
    r: Thread,
    head: String,
    spec: crate::projects::review_rounds::checklist::Spec,
}

impl Handoff {
    async fn start(route: &str) -> Self {
        let (d, st, _sink, t) = claude_fixture().await;
        let head = "c".repeat(40);
        fs::write(d.path().join("head"), &head).unwrap();
        fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
        let r = st.store.create_thread(&t.project_id, "Review", "Inspect", if route == "codex" { "codex" } else { "claude" }, t.account_id.as_deref().unwrap(), None, "read_only", "user").unwrap();
        st.store.conn().execute("UPDATE threads SET cloud=?2 WHERE id=?1", rusqlite::params![r.id, route != "local"]).unwrap();
        let r = st.store.thread(&r.id).unwrap();
        let spec = fixture::round(&st, &r.id, &t.id, &head).await.unwrap().spec;
        enable_handoffs(&st, &t);
        Self { _d: d, st, t, r, head, spec }
    }

    async fn verdict(&self, word: &str, report: &Value) -> std::result::Result<String, String> {
        let mut given = crate::projects::review_rounds::Given::arguments(word == "PASS", "Read it all.", Some(report));
        if word == "FAIL" { given.outcome = cloud::Outcome::Fail; }
        crate::mcp::tools::record_verdict(&self.st, &self.r, &mut self.st.store.thread(&self.t.id).unwrap(), &given, &self.head, &self.r.backend, "Reviewer").await.map_err(|e| e.to_string())
    }

    /// Let the worker's passes run, and count the corrections it was charged.
    async fn corrections(&self) -> usize {
        for _ in 0..3 { autopilot::advance(&self.st, &self.st.sink(), &self.t.id).await; }
        tokio::time::sleep(Duration::from_millis(50)).await;
        autopilot::history(&self.st, &self.t.id).unwrap().iter().filter(|c| c.action == "correct").count()
    }

    fn held(&self) -> Option<String> {
        crate::projects::review_rounds::held(&self.st.store, &self.t.id, &self.head).unwrap()
    }
}

/// Whatever id a confirmed blocker comes back under, it stays one until its number is answered: the
/// commit stays held, and the worker is charged once.
#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_blocker_cant_be_made_small_under_its_first_id() {
    for route in ROUTES {
        let h = Handoff::start(route).await;
        let fail = fixture::report(&h.spec, "FAIL", "Loses the last line");
        h.verdict("FAIL", &fail).await.unwrap();
        assert_eq!(h.corrections().await, 1, "{route}");
        for (id, severity, title, why) in [("F1", "follow_up", "Loses the last line", "Finding F1 is R1, which you confirmed as blocking"), ("R1", "follow_up", "A detail", "Finding R1 is R1, which you confirmed as blocking"),
            ("F1", "blocking", "Another problem", "Finding F1 is already R1")] {
            let word = if severity == "blocking" { "FAIL" } else { "PASS" };
            let mut v = fixture::report(&h.spec, word, "");
            v["findings"] = fail["findings"].clone();
            for (k, x) in [("id", id), ("severity", severity), ("title", title), ("kind", if severity == "blocking" { "crash" } else { "other" })] { v["findings"][0][k] = json!(x); }
            let e = h.verdict(word, &v).await.unwrap_err();
            assert!(e.contains(why) && e.contains("doesn't count"), "{route}, {id}: {e}");
            assert!(h.held().unwrap().contains("R1"), "{route}, {id}");
            assert!(review_gate(&h.st, &h.t).await.is_err(), "{route}, {id}");
            assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (1, 1), "{route}, {id}");
        }
        let kept = crate::projects::review_rounds::fixture::confirmed(&h.st.store, &h.t.id);
        assert_eq!(kept, [("Loses the last line".to_string(), true, true)], "{route}");
        // Saying it again as it was is fine, and answering its number takes it back.
        h.verdict("FAIL", &fail).await.unwrap();
        assert!(h.held().is_some());
        let spec = fixture::round(&h.st, &h.r.id, &h.t.id, &h.head).await.unwrap().spec;
        h.verdict("PASS", &fixture::report(&spec, "PASS", "")).await.unwrap();
        assert!(h.held().is_none(), "{route}");
    }
}

/// A recheck that couldn't look at a confirmed blocker leaves it open: the commit stays held although
/// another reviewer passes it, the next checklist has it, and nobody is charged for it twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_recheck_leaves_the_blocker_open() {
    for route in ROUTES {
        for word in ["BLOCKED", "FAIL"] {
            let h = Handoff::start(route).await;
            h.verdict("FAIL", &fixture::report(&h.spec, "FAIL", "Loses the last line")).await.unwrap();
            assert_eq!(h.corrections().await, 1, "{route}, {word}");
            let spec = fixture::round(&h.st, &h.r.id, &h.t.id, &h.head).await.unwrap().spec;
            let mut again = fixture::report(&spec, word, "Another crash");
            *again["checks"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == "R1").unwrap() = json!({"id": "R1", "status": "blocked", "reason": "No display to run its reproduction"});
            if word == "FAIL" {
                // Its first id is still that finding, so it can't be reported as well.
                let e = h.verdict(word, &{ let mut v = again.clone(); v["findings"][0]["title"] = json!("Loses the last line"); v }).await.unwrap_err();
                assert!(e.contains("Finding F1 is R1, which is marked blocked"), "{route}: {e}");
                again["findings"][0]["id"] = json!("F2");
            }
            h.verdict(word, &again).await.unwrap();
            let mut want = vec![("Loses the last line".to_string(), true, true)];
            if word == "FAIL" { want.push(("Another crash".into(), true, true)); }
            assert_eq!(fixture::confirmed(&h.st.store, &h.t.id), want, "{route}, {word}");
            // One correction for the commit, and a blocked review adds no verdict.
            assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (1, if word == "FAIL" { 2 } else { 1 }), "{route}, {word}");
            // Another reviewer passes it.
            std::thread::sleep(Duration::from_millis(3));
            let other = h.st.store.create_thread(&h.t.project_id, "Review", "Inspect", "codex", h.t.account_id.as_deref().unwrap(), None, "read_only", "user").unwrap();
            let g = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: other.id.clone(), project_id: h.t.project_id.clone() };
            fixture::record(&h.st, &g, &json!({"id": h.t.id, "expected_sha": h.head, "passed": true, "summary": "All good."})).await.unwrap();
            assert_eq!(verdicts(&h.st, &h.t).last().unwrap().0, "passed", "{route}, {word}");
            assert!(h.held().unwrap().contains("R1"), "{route}, {word}");
            let e = review_gate(&h.st, &h.t).await.err().unwrap().to_string();
            assert!(e.contains("must change, and nobody has settled it for this commit: R1"), "{route}, {word}: {e}");
            assert_eq!(h.corrections().await, 1, "{route}, {word}");
            // The next commit is asked about it.
            let next = "d".repeat(40);
            let text = crate::projects::review_rounds::open(&h.st, &h.t, &next, crate::projects::review_rounds::Route::Codex).await.unwrap();
            assert!(text.contains("[R1] Loses the last line"), "{route}, {word}: {text}");
            // Its own reviewer looks at it after all.
            let spec = fixture::round(&h.st, &h.r.id, &h.t.id, &h.head).await.unwrap().spec;
            h.verdict("PASS", &fixture::report(&spec, "PASS", "")).await.unwrap();
            assert!(h.held().is_none(), "{route}, {word}");
            review_gate(&h.st, &h.t).await.unwrap();
        }
    }
}

/// A run that was stopped is no failure of the commit: nobody is charged, nothing is recorded, and a
/// run that did fail counts once.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_run_charges_nobody() {
    for route in ROUTES {
        let h = Handoff::start(route).await;
        let claim = |code: Value| {
            let mut v = fixture::report(&h.spec, "FAIL", "The tests fail");
            v["proof"]["runs"] = json!([{"command": "cargo test --lib", "result": "failed", "exit_code": code, "summary": "Stopped after 600 s"}]);
            v
        };
        for (state, code, why) in [("timed_out", json!(124), "Stopped from outside"), ("killed", json!(137), "Stopped from outside"), ("timed_out", json!(null), "exit_code"), ("killed", json!(101), "no failed run"), ("timed_out", json!(1), "no failed run")] {
            // Only this computer has records to compare a made-up exit code with.
            if route != "local" && why == "no failed run" { continue; }
            if route == "local" { fixture::seen(&h.st, &h.r.id, &h.head, "cargo test --lib", state); }
            let e = h.verdict("FAIL", &claim(code.clone())).await.unwrap_err();
            assert!(e.contains(why), "{route}, {state}, {code}: {e}");
            assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (0, 0), "{route}, {state}, {code}");
            assert!(crate::projects::review_rounds::fixture::confirmed(&h.st.store, &h.t.id).is_empty());
            assert!(review_gate(&h.st, &h.t).await.is_err());
        }
        if route == "local" { fixture::seen(&h.st, &h.r.id, &h.head, "cargo test --lib", "failed"); }
        h.verdict("FAIL", &claim(json!(101))).await.unwrap();
        assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (1, 1), "{route}");
        assert!(h.held().is_some());
    }
}

/// "No longer optional" doesn't excuse the proof, on any route: the commit isn't passed or published,
/// and the worker isn't charged.
#[tokio::test(flavor = "multi_thread")]
async fn an_unclear_word_doesnt_excuse_the_proof() {
    for route in ROUTES {
        for (said, excused) in [("`python3 scripts/proof.py` is no longer optional.", false), ("`python3 scripts/proof.py` is no longer needed.", true)] {
            let v = start_on(route, "Review it", |d, st, t| {
                fs::write(d.path().join("rules"), "Prove changes with `python3 scripts/proof.py`.\n").unwrap();
                st.store.add_item(&t.id, "user", &st.settings().user_name, said, None, None, None).unwrap();
            }).await;
            assert_eq!(v.r.task.contains("isn't needed any more by"), excused, "{route}: {}", v.r.task);
            let mut report = v.report("PASS", "").await;
            *report["checks"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == "run:python3 scripts/proof.py").unwrap() =
                json!({"id": "run:python3 scripts/proof.py", "status": "not_applicable", "reason": "The user said that nobody needs it"});
            report["proof"]["runs"][0]["command"] = json!("cargo test");
            if route == "local" { fixture::seen(&v.st, &v.r.id, &v.head, "cargo test", "passed"); }
            let told = v.answer("PASS", &v.head, "All good.", Some(&report)).await;
            if excused {
                assert_eq!((told, v.verdicts()), (None, vec!["passed".to_string()]), "{route}");
            } else {
                assert!(told.unwrap().contains("Only the user can say that it isn't needed"), "{route}");
                v.counts_for_nothing(route).await;
            }
            v.end().await;
        }
    }
}

/// Each newer word about the proof that isn't a plain waiver makes it required again, also in the
/// message that waives it: a pass without it isn't recorded, and nothing can be published.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_request_takes_the_waiver_back() {
    const FREE: &str = "`python3 scripts/proof.py` is no longer needed.";
    for route in ROUTES {
        let v = start_on(route, "Review it", |d, _, _| fs::write(d.path().join("rules"), "Prove changes with `python3 scripts/proof.py`.\n").unwrap()).await;
        if route == "local" { fixture::seen(&v.st, &v.r.id, &v.head, "cargo test", "passed"); }
        let say = |text: &str| {
            std::thread::sleep(Duration::from_millis(3));
            v.st.store.add_item(&v.t.id, "user", &v.st.settings().user_name, text, None, None, None).unwrap();
        };
        let pass = || async {
            let mut report = v.report("PASS", "").await;
            *report["checks"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == "run:python3 scripts/proof.py").unwrap() =
                json!({"id": "run:python3 scripts/proof.py", "status": "not_applicable", "reason": "The user said that nobody needs it"});
            report["proof"]["runs"] = json!(["cargo test", "make test"].map(|c| json!({"command": c, "result": "passed", "exit_code": 0, "summary": "12 passed"})));
            let given = crate::projects::review_rounds::Given::arguments(true, "All good.", Some(&report));
            crate::mcp::tools::record_verdict(&v.st, &v.r, &mut v.st.store.thread(&v.t.id).unwrap(), &given, &v.head, &v.r.backend, "Reviewer").await.map_err(|e| e.to_string())
        };
        let later = ["Do run `python3 scripts/proof.py && make test` after all.", "Do run `python3 ./scripts/proof.py` after all.", "Do run `./scripts/proof.py` after all.", "`scripts/proof.py`", "Do run python3 scripts/proof.py after all.",
            "Do run scripts/proof.py after all.", "Do run it after all.",
            "Run **python3 scripts/proof.py**.", "Run python3 scripts/proof.py—no exceptions.", "```python3 scripts/proof.py```", "It must be run.", "Run /home/ana/council/scripts/proof.py.", "Run `/home/ana/council/scripts/proof.py`.", "- Always run the full proof.", "Run the tests again.",
            "It has to pass before every merge.", "Make sure it passes.", "Don't merge without it.", "I still want it in every review.", "Turn it back on.", "Actually, I do want it for this one.",
            "My last instruction no longer applies.", "Disregard my last note.", "Strike my last instruction.", "Treat my last message as void.", "The exception is over.", "On reflection, include the full thing.", "Not for release work.", "`cargo test` alone is not enough.", "The amnesty has ended."].map(String::from);
        let same = ["X Run `python3 scripts/proof.py && make test`.", "X Not true: always run it.", "X\n\n- Only on Windows.", "X Do run ./scripts/proof.py on Fridays.", "X Run **python3 scripts/proof.py**.", "X\n\n```python3 scripts/proof.py```", "- X\n- Always run the full proof."].map(|t| t.replace('X', FREE));
        for text in later.iter().chain(&same) {
            say(FREE);
            say(text);
            let e = pass().await.unwrap_err();
            assert!(e.contains("Only the user can say that it isn't needed"), "{route}, {text}: {e}");
            v.counts_for_nothing(text).await;
        }
        // An answer to a question that names no command.
        say(FREE);
        let d = v.st.store.add_decision(&v.t.project_id, &v.t.id, "Worker", "May we skip the tests for this one?", &[], None).unwrap();
        std::thread::sleep(Duration::from_millis(3));
        v.st.store.answer_decision(&d.id, "No, run the tests.").unwrap();
        assert!(pass().await.is_err(), "{route}");
        v.counts_for_nothing("an answer").await;
        // The same in the user's instructions, which are read again for each verdict.
        let instruct = |text: &str| v.st.store.conn().execute("UPDATE projects SET instructions=?2 WHERE id=?1", [&v.t.project_id, text]).unwrap();
        std::thread::sleep(Duration::from_millis(3));
        if route != "local" {
            // What was judged and what a cloud sees are two texts: the private folder stays here.
            let spec = fixture::round(&v.st, &v.r.id, &v.t.id, &v.head).await.unwrap().spec;
            assert!(!serde_json::to_string(&spec).unwrap().contains("/home/ana"), "{route}");
        }
        instruct(FREE);
        say(FREE);
        // What is plainly about something else leaves it alone.
        say("Also make the button round.");
        pass().await.unwrap();
        assert_eq!(v.verdicts(), ["passed"], "{route}");
        review_gate(&v.st, &v.t).await.unwrap();
        v.end().await;
    }
}

/// The worker pushes while Council checks a report: it is kept as refused, gives nothing a number,
/// and a failure still takes the clearance of the old commit back.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_during_the_check_refuses_the_report() {
    for route in ROUTES {
        for word in ["PASS", "FAIL"] {
            let v = start(route).await;
            let report = v.report(word, "Loses the last line").await;
            // Council hasn't read the changed files yet, so it does while it checks.
            v.st.store.conn().execute("UPDATE review_rounds SET spec=json_set(spec,'$.files',NULL) WHERE target=?1", [&v.t.id]).unwrap();
            let moved = "4".repeat(40);
            if route != "local" { commit(&v.d, "codex/more", &moved, "more"); }
            fs::write(v.d.path().join("head-during-check"), &moved).unwrap();
            v.answer(word, &v.head, "Read it all.", Some(&report)).await;
            assert!(!v.d.path().join("head-during-check").exists(), "{route}: the push landed");
            v.counts_for_nothing(route).await;
            let saved = fixture::saved(&v.st.store, &v.t.id);
            assert_eq!((saved.len(), saved[0].0.as_str(), saved[0].1.as_str()), (1, "refused", word), "{route}: {saved:?}");
            let g = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: v.t.project_id.clone(), thread_id: "fixture".into() };
            let all: Value = serde_json::from_str(&crate::mcp::tools::call(&v.st, &g, "review_reports", &json!({"id": v.t.id})).await.unwrap()).unwrap();
            assert_eq!((all["findings"].as_array().unwrap().len(), &all["reports"][0]["report"]["checks"]), (0, &report["checks"]), "{route}");
            v.end().await;
        }
    }
}

/// A review whose last line Council can't read is kept whole, holds the commit if it found a
/// problem, and its reviewer or the next one completes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_without_a_readable_verdict_is_kept() {
    for route in ["codex", "web"] {
        for end in ["", "\nCOUNCIL_VERDICT: FAIL", "\nCOUNCIL_VERDICT: FAIL HEAD\nThanks!", "\nCOUNCIL_VERDICT: MAYBE HEAD"] {
            let v = start(route).await;
            let report = v.report("FAIL", "Loses the last line").await;
            let message = format!("Broken.\n```council-review\n{report}\n```{}", end.replace("HEAD", &v.head));
            let told = v.hand_in(false, &v.head, "Broken.", None, &message).await.unwrap_or_else(|| panic!("{route} {end:?}: nobody told the reviewer"));
            assert!(told.contains("doesn't end with a COUNCIL_VERDICT line"), "{route} {end:?}: {told}");
            v.counts_for_nothing(route).await;
            let saved = fixture::saved(&v.st.store, &v.t.id);
            assert_eq!((saved.len(), saved[0].0.as_str(), saved[0].1.as_str()), (1, "incomplete", "FAIL"), "{route} {end:?}");
            let held = crate::projects::review_rounds::held(&v.st.store, &v.t.id, &v.head).unwrap();
            assert!(held.unwrap().contains("must change"), "{route} {end:?}");
            // The next reviewer is shown it.
            let text = crate::projects::review_rounds::open(&v.st, &v.t, &v.head, crate::projects::review_rounds::Route::Codex).await.unwrap();
            assert!(text.contains("U1 [broken_feature] Loses the last line"), "{route} {end:?}");
            v.answer("FAIL", &v.head, "Broken.", Some(&report)).await;
            assert_eq!(v.verdicts(), ["failed"], "{route} {end:?}");
            v.end().await;
        }
    }
}

/// A report that doesn't count never changes what another reviewer confirmed.
#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_report_leaves_confirmed_findings_alone() {
    for route in ROUTES {
        let v = start(route).await;
        // Another reviewer's complete failure of this commit.
        let other = v.st.store.create_thread(&v.t.project_id, "Review", "Inspect", "claude", v.r.account_id.as_deref().unwrap(), None, "read_only", "user").unwrap();
        let g = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: other.id.clone(), project_id: v.t.project_id.clone() };
        fixture::record(&v.st, &g, &json!({"id": v.t.id, "expected_sha": v.head, "passed": false, "summary": "Loses the last line"})).await.unwrap();
        let mut report = v.report("PASS", "").await;
        let mut f = v.report("FAIL", "Only a detail").await["findings"][0].clone();
        f["id"] = json!("R1");
        f["severity"] = json!("follow_up");
        f["kind"] = json!("other");
        report["findings"] = json!([f]);
        report["checks"].as_array_mut().unwrap().retain(|e| e["id"] != "rules");
        assert!(v.answer("PASS", &v.head, "Fine.", Some(&report)).await.unwrap().contains("Not covered: rules"), "{route}");
        assert_eq!(v.verdicts(), ["failed"], "{route}");
        let g = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: v.t.project_id.clone(), thread_id: "fixture".into() };
        let all: Value = serde_json::from_str(&crate::mcp::tools::call(&v.st, &g, "review_reports", &json!({"id": v.t.id})).await.unwrap()).unwrap();
        assert_eq!((all["findings"].as_array().unwrap().len(), &all["findings"][0]["open"], &all["findings"][0]["finding"]["title"]), (1, &json!(true), &json!("Loses the last line")), "{route}");
        v.end().await;
    }
}

/// Everything a cloud reviewer is sent has been through the same filter: the coordinator's task and
/// title, the worker's title, its task and the user's answers, and later messages.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_private_is_sent_to_a_cloud_reviewer() {
    for route in ROUTES {
        let v = start_on(route, "Review it. password = demo-value, token: Bearer demo-value, see /home/ana/x", |_, st, t| {
            st.store.conn().execute("UPDATE threads SET task='Fix login with password = demo-value', title='Login token: Bearer demo-value' WHERE id=?1", [&t.id]).unwrap();
            let d = st.store.add_decision(&t.project_id, &t.id, "Worker", "Which api key = demo-value?", &["secret: demo-value".into()], None).unwrap();
            st.store.answer_decision(&d.id, "token: Bearer demo-value").unwrap();
        }).await;
        let all = format!("{} {}", v.r.title, v.r.task);
        assert_eq!((all.contains("demo-value"), all.contains("/home/ana")), (route == "local", route == "local"), "{route}: {all}");
        v.end().await;
    }
    // Started by Council itself, and written to later.
    let (d, st, sink, t) = claude_fixture().await;
    let head = "c".repeat(40);
    fs::write(d.path().join("head"), &head).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
    st.store.conn().execute("UPDATE threads SET title='Login password = demo-value' WHERE id=?1", [&t.id]).unwrap();
    enable_handoffs(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    let r = reviewers(&st, &t).remove(0);
    assert!(!format!("{} {}", r.title, r.task).contains("demo-value") && r.title.contains("Login password"), "{} {}", r.title, r.task);
    named(&st, &r).await;
    let g = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: t.project_id.clone(), thread_id: "fixture".into() };
    crate::mcp::tools::call(&st, &g, "message_worker", &json!({"id": r.id, "text": "Try it with password = demo-value"})).await.unwrap();
    let said = texts(&st, &r.id);
    assert!(said.iter().any(|x| x.contains("Try it with password = [withheld]")) && !said.iter().any(|x| x.contains("demo-value")), "{said:?}");
}

/// The same command in two folders is two proofs, on every route.
#[tokio::test(flavor = "multi_thread")]
async fn a_proof_in_one_folder_is_none_for_another() {
    for route in ROUTES {
        let v = start_on(route, "Review it", |d, _, _| fs::write(d.path().join("rules"), "```\ncd ui\nnpm test\ncd ../api\nnpm test\n```\n").unwrap()).await;
        assert!(v.r.task.contains("[run:cd ui && npm test]") && v.r.task.contains("[run:cd api && npm test]"), "{route}: {}", v.r.task);
        let whole = v.report("PASS", "").await;
        let mut half = whole.clone();
        half["proof"]["runs"].as_array_mut().unwrap().truncate(1);
        let told = v.answer("PASS", &v.head, "All good.", Some(&half)).await.unwrap();
        assert!(told.contains("run:cd api && npm test"), "{route}: {told}");
        v.counts_for_nothing(route).await;
        v.answer("PASS", &v.head, "All good.", Some(&whole)).await;
        assert_eq!(v.verdicts(), ["passed"], "{route}");
        v.end().await;
    }
}

/// A run that only collects or lists the tests is no proof, however it is told to.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_lists_tests_passes_nothing() {
    for route in ROUTES {
        let h = Handoff::start(route).await;
        for (command, summary) in [("PYTEST_ADDOPTS=--collect-only pytest", "12 tests collected"), ("pytest", "12 tests collected in 0.1s"), ("npx vitest list", "12 tests"), ("cargo nextest list", "12 tests"), ("go test -list .", "12 tests"), ("make -n test", "12 tests"),
            ("ctest -N", "Total Tests: 12"), ("ctest", "Total Tests: 12"), ("cargo test", "12 tests")] {
            let mut v = fixture::report(&h.spec, "PASS", "");
            v["proof"]["runs"] = json!([{"command": command, "result": "passed", "exit_code": 0, "summary": summary}]);
            if route == "local" { fixture::seen(&h.st, &h.r.id, &h.head, command, "passed"); }
            assert!(h.verdict("PASS", &v).await.is_err(), "{route}: {command}, {summary}");
        }
        assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (0, 0), "{route}");
        assert!(review_gate(&h.st, &h.t).await.is_err());
        h.verdict("PASS", &fixture::report(&h.spec, "PASS", "")).await.unwrap();
        review_gate(&h.st, &h.t).await.unwrap();
    }
}

/// The project's proof that can't run where the reviewer is says nothing about the commit: no verdict,
/// no charge, and the commit stays unpublished. A failure for another reason still counts.
#[tokio::test(flavor = "multi_thread")]
async fn a_proof_that_couldnt_run_charges_nobody() {
    for route in ROUTES {
        let h = Handoff::start(route).await;
        const PROOF: &str = "python3 scripts/proof.py";
        let claim = |code: i64, summary: &str| {
            let mut v = fixture::report(&h.spec, "FAIL", "The proof fails");
            v["findings"][0]["kind"] = json!("broken_build");
            v["proof"]["runs"] = json!([{"command": PROOF, "result": "failed", "exit_code": code, "summary": summary}]);
            v
        };
        if route == "local" { fixture::seen(&h.st, &h.r.id, &h.head, PROOF, "failed"); }
        for (code, summary) in [(2, "Council proof: NOT RUN. This container can't run it. Missing: glslc"), (2, "It ended"), (101, "Council proof: NOT RUN. Missing: glslc")] {
            let e = h.verdict("FAIL", &claim(code, summary)).await.unwrap_err();
            assert!(e.contains("says nothing about the commit"), "{route}, {code}: {e}");
            assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (0, 0), "{route}, {code}");
            assert!(fixture::confirmed(&h.st.store, &h.t.id).is_empty() && review_gate(&h.st, &h.t).await.is_err(), "{route}");
        }
        let blocked = h.verdict("BLOCKED", &fixture::report(&h.spec, "BLOCKED", "glslc")).await;
        if route != "local" || blocked.is_ok() {
            assert!(blocked.unwrap().contains("neither a pass nor a failure"), "{route}");
        }
        assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (0, 0), "{route}");
        assert!(review_gate(&h.st, &h.t).await.is_err(), "{route}");
        // Another problem, without that run.
        let mut real = fixture::report(&h.spec, "FAIL", "Loses the last line");
        real["proof"] = json!({});
        *real["checks"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == "proof").unwrap() = json!({"id": "proof", "status": "blocked", "reason": "The proof needs glslc, which is missing here"});
        h.verdict("FAIL", &real).await.unwrap();
        assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (1, 1), "{route}");
        assert!(h.held().is_some());
    }
}

/// What the user asks reviewers to run, in a message or in changed instructions, is a run the review
/// needs, also when it is under way.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_newly_asks_for_has_to_run() {
    for route in ROUTES {
        for how in ["before", "message", "instructions", "bare", "answer"] {
            let ask = |st: &AppState, t: &Thread| match how {
                "before" | "message" => { st.store.add_item(&t.id, "user", &st.settings().user_name, "Reviewers must also run `make e2e` on every commit. Its log is in /home/ana/log.", None, None, None).unwrap(); }
                "answer" => {
                    let d = st.store.add_decision(&t.project_id, &t.id, "Worker", "Should reviewers also run `make e2e`?", &[], None).unwrap();
                    st.store.answer_decision(&d.id, "Yes").unwrap();
                }
                _ => { st.store.conn().execute("UPDATE projects SET instructions=?2 WHERE id=?1", [t.project_id.as_str(), if how == "bare" { "Reviewers must also run make e2e on every commit." } else { "Reviewers must also run `make e2e`." }]).unwrap(); }
            };
            let v = start_on(route, "Review it", |_, st, t| if how == "before" { ask(st, t) }).await;
            assert_eq!(v.r.task.contains("[run:make e2e]"), how == "before", "{route}, {how}");
            let mut old = v.report("PASS", "").await;
            if how == "before" {
                old["proof"]["runs"] = json!([{"command": "cargo test", "result": "passed", "exit_code": 0, "summary": "12 passed"}]);
                if route == "local" { fixture::seen(&v.st, &v.r.id, &v.head, "cargo test", "passed"); }
            } else {
                ask(&v.st, &v.t);
            }
            let told = v.answer("PASS", &v.head, "All good.", Some(&old)).await.unwrap();
            assert!(told.contains("run:make e2e") && (how == "before" || told.contains("is new")) && !(route != "local" && told.contains("/home/ana")), "{route}, {how}: {told}");
            v.counts_for_nothing(route).await;
            // Nothing else stands in for it.
            let now = v.report("PASS", "").await;
            if route == "local" {
                let mut skip = now.clone();
                *skip["checks"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == "run:make e2e").unwrap() = json!({"id": "run:make e2e", "status": "not_applicable", "reason": "The unit tests cover the same ground"});
                assert!(v.answer("PASS", &v.head, "All good.", Some(&skip)).await.unwrap().contains("The user asked for exactly this"));
                v.counts_for_nothing(route).await;
            }
            assert_eq!(v.answer("PASS", &v.head, "All good.", Some(&now)).await, None, "{route}, {how}");
            assert_eq!(v.verdicts(), ["passed"], "{route}, {how}");
            v.end().await;
        }
    }
}

/// A pass doesn't release work that waits for this one while another reviewer's finding stands.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_commit_releases_no_dependent() {
    for route in ROUTES {
        let h = Handoff::start(route).await;
        let (st, t) = (&h.st, &h.t);
        let g = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: t.project_id.clone(), thread_id: "fixture".into() };
        let ready = json!({"id": t.id, "reason": "ready"});
        h.verdict("FAIL", &fixture::report(&h.spec, "FAIL", "Loses the last line")).await.unwrap();
        assert_eq!(h.corrections().await, 1, "{route}");
        std::thread::sleep(Duration::from_millis(3));
        let other = st.store.create_thread(&t.project_id, "Review", "Inspect", "codex", t.account_id.as_deref().unwrap(), None, "read_only", "user").unwrap();
        let o = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: other.id.clone(), project_id: t.project_id.clone() };
        fixture::record(st, &o, &json!({"id": t.id, "expected_sha": h.head, "passed": true, "summary": "All good."})).await.unwrap();
        assert_eq!(verdicts(st, t).last().unwrap().0, "passed", "{route}");
        assert!(!autopilot::passed(st, t).await.unwrap(), "{route}");
        let next = st.store.create_thread(&t.project_id, "Next", "Go on", "claude", t.account_id.as_deref().unwrap(), None, "edit_in_worktree", "user").unwrap();
        st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,json_object('dependencies',json_array(?2)))", [&next.id, &t.id]).unwrap();
        let e = crate::mcp::tools::call(st, &g, "mark_worker_done", &ready).await.unwrap_err().to_string();
        assert!(e.contains("no review passed its newest commit"), "{route}: {e}");
        assert_eq!(h.corrections().await, 1, "{route}");
        assert!(st.store.thread(&t.id).unwrap().status != "done", "{route}");
        std::thread::sleep(Duration::from_millis(3));
        let spec = fixture::round(st, &h.r.id, &t.id, &h.head).await.unwrap().spec;
        h.verdict("PASS", &fixture::report(&spec, "PASS", "")).await.unwrap();
        assert!(h.held().is_none(), "{route}");
    }
}

/// The coordinator quotes a piece of a review to a cloud worker: a piece of a private path is private too.
#[tokio::test(flavor = "multi_thread")]
async fn a_partial_quotation_holds_no_private_details() {
    for route in ROUTES {
        let h = Handoff::start(route).await;
        let e = h.verdict("PASS", &fixture::report(&h.spec, "FAIL", "Reads /home/ana/taxes/2025.csv")).await.unwrap_err();
        assert!(e.contains("PASS"), "{route}: {e}");
        let out = |text: &str| crate::projects::review_rounds::outgoing(&h.st.store, &h.t, text).unwrap();
        // From an unfinished report as well as a recorded one.
        for _ in 0..2 {
            for text in ["It reads ana/taxes/2025.csv.", "See taxes/2025.csv there", "It reads /home/ana/taxes"] {
                let safe = out(text);
                assert!(safe.contains("[withheld]") && !safe.contains("taxes") && !safe.contains("ana"), "{route}: {safe}");
            }
            assert_eq!(out("Use /opt/tools and src/lib.rs."), "Use /opt/tools and src/lib.rs.");
            h.verdict("FAIL", &fixture::report(&h.spec, "FAIL", "Reads /home/ana/taxes/2025.csv")).await.unwrap();
        }
    }
}

/// A required test that really runs is asked for and accepted, although its options or variables look
/// a little like those that list or skip tests.
#[tokio::test(flavor = "multi_thread")]
async fn a_required_test_isnt_taken_for_a_listing() {
    for route in ROUTES {
        for command in ["npx jest --collectCoverage", "dotnet test --collect \"XPlat Code Coverage\"", "SKIP_PREFLIGHT_CHECK=true npm test", "PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm test",
            "tox -e py312 -- -n auto", "just test -n 4", "nox -- -l", "npm run test:list", "npm run test:plan", "make test-list"] {
            let v = start_on(route, "Review it", |d, _, _| fs::write(d.path().join("rules"), format!("Reviewers must run `{command}` on every commit.\n")).unwrap()).await;
            assert!(v.r.task.contains(&format!("[run:{command}]")), "{route}: {}", v.r.task);
            let whole = v.report("PASS", "").await;
            let mut less = whole.clone();
            less["proof"]["runs"] = json!([{"command": "cargo test", "result": "passed", "exit_code": 0, "summary": "12 passed"}]);
            if route == "local" { fixture::seen(&v.st, &v.r.id, &v.head, "cargo test", "passed"); }
            let told = v.answer("PASS", &v.head, "All good.", Some(&less)).await.unwrap();
            assert!(told.contains(&format!("run:{command}")), "{route}: {told}");
            v.counts_for_nothing(route).await;
            let mut whole = whole;
            if command.ends_with("list") || command.ends_with("plan") {
                // It ran as asked, and still proves nothing by itself. A cloud session is reminded only once.
                if route == "local" {
                    let told = v.answer("PASS", &v.head, "All good.", Some(&whole)).await.unwrap();
                    assert!(told.contains("PASS needs a build or test that really ran"), "{route}: {told}");
                    v.counts_for_nothing(route).await;
                }
                whole["proof"]["runs"].as_array_mut().unwrap().extend(less["proof"]["runs"].as_array().unwrap().clone());
            }
            assert_eq!(v.answer("PASS", &v.head, "All good.", Some(&whole)).await, None, "{route}: {command}");
            assert_eq!(v.verdicts(), ["passed"], "{route}");
            review_gate(&v.st, &v.t).await.unwrap();
            v.end().await;
        }
    }
}

/// A command that never ran, however it was started, charges nobody. One that ran and failed does.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_never_happened_charges_nobody() {
    for route in ROUTES {
        let h = Handoff::start(route).await;
        let claim = |command: &str, code: i64, summary: &str| {
            let mut v = fixture::report(&h.spec, "FAIL", "The build is broken");
            v["findings"][0]["kind"] = json!("broken_build");
            v["proof"]["runs"] = json!([{"command": command, "result": "failed", "exit_code": code, "summary": summary}]);
            v
        };
        for (command, code, summary, why) in [("python3 scripts/proof.py 2>&1 | tail -60", 2, "NOT RUN: glslc is missing", "says nothing about the commit"), ("python3 scripts/proof.py > proof.log 2>&1", 2, "NOT RUN: glslc is missing", "says nothing about the commit"),
            ("timeout 7200 python3 scripts/proof.py", 2, "NOT RUN: glslc is missing", "says nothing about the commit"), ("cargo test", 127, "cargo: command not found", "says nothing about the commit"),
            ("uv run scripts/proof.py", 2, "NOT RUN: glslc is missing", "says nothing about the commit"), ("python3.12 scripts/proof.py", 2, "NOT RUN: glslc is missing", "says nothing about the commit"),
            ("timeout 60 cargo build && npm test", 1, "The build failed", "Several commands in one failed run"), ("npm ci && npm test", 1, "npm ci failed", "Several commands in one failed run")] {
            let e = h.verdict("FAIL", &claim(command, code, summary)).await.unwrap_err();
            assert!(e.contains(why), "{route}, {command}: {e}");
            assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (0, 0), "{route}, {command}");
            assert!(fixture::confirmed(&h.st.store, &h.t.id).is_empty() && review_gate(&h.st, &h.t).await.is_err(), "{route}, {command}");
        }
        if route == "local" { fixture::seen(&h.st, &h.r.id, &h.head, "cargo test", "failed"); }
        h.verdict("FAIL", &claim("cargo test", 101, "11 passed, 1 failed")).await.unwrap();
        assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (1, 1), "{route}");
        assert!(h.held().is_some() && review_gate(&h.st, &h.t).await.is_err(), "{route}");
    }
}

/// Words like "not installed" or "not run" in a summary excuse no real failure: it is charged once and
/// holds the commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_real_failure_is_charged_whatever_its_words() {
    for route in ROUTES {
        for (command, code, summary) in [("cargo test", 101, "test plugin_not_installed_is_reported panicked"), ("npm run build", 1, "This commit imports lodash, which is not installed because package.json lacks it"),
            ("python3 scripts/proof.py", 1, "Front-end types failed, so the app build was not run")] {
            let h = Handoff::start(route).await;
            let mut v = fixture::report(&h.spec, "FAIL", "The build is broken");
            v["findings"][0]["kind"] = json!("broken_build");
            v["proof"]["runs"] = json!([{"command": command, "result": "failed", "exit_code": code, "summary": summary}]);
            if route == "local" {
                fixture::seen(&h.st, &h.r.id, &h.head, command, &format!("failed {code}"));
            }
            h.verdict("FAIL", &v).await.unwrap();
            assert_eq!((h.corrections().await, verdicts(&h.st, &h.t).len()), (1, 1), "{route}: {command}");
            assert!(h.held().is_some() && review_gate(&h.st, &h.t).await.is_err(), "{route}: {command}");
        }
    }
}

/// No piece of any kind of secret in a recorded finding reaches the cloud worker, in a message of the
/// coordinator's or in Council's correction.
#[tokio::test(flavor = "multi_thread")]
async fn no_piece_of_a_secret_goes_out() {
    for route in ROUTES {
        for (title, quotes, never) in [
            ("Prints PASSWORD=Sommer2026blau", vec!["see src/lib.rs:12:Sommer2026blau", "(src/lib.rs:Sommer2026blau)"], "2026"),
            ("Logs postgres://app:Winter2027gruen@db.intern.net/prod", vec!["it starts with Winter2027", "it ends with 2027gruen"], "2027"),
            ("Prints password: Kirsch@Torte2029", vec!["rte2029"], "2029"),
            ("Prints AWS_SECRET=wJalrXUtnFEMI/K7MDENGzz/bPxRfiCYQQQKEY", vec!["it starts with wJalrXUt", "it ends with CYQQQKEY"], "wJal"),
            ("Prints PASSWORD=\"Herbst 2028 rotgold\"", vec!["it ends with rotgold", "it starts with Herbst"], "rotgold"),
        ] {
            let h = Handoff::start(route).await;
            let mut fail = fixture::report(&h.spec, "FAIL", title);
            fail["findings"][0]["locations"] = json!(["src/lib.rs:12"]);
            h.verdict("FAIL", &fail).await.unwrap();
            for quote in quotes {
                let safe = crate::projects::review_rounds::outgoing(&h.st.store, &h.t, quote).unwrap();
                let last = quote.rsplit([' ', ':']).next().unwrap().trim_end_matches(')');
                assert!(safe.contains("[withheld]") && !safe.contains(last) && (!quote.contains("src/lib.rs") || safe.contains("src/lib.rs")), "{route}, {quote}: {safe}");
            }
            let text = h.st.store.items(&h.t.id, None).unwrap().into_iter().find(|i| i.kind == "review").unwrap().text;
            let sent = crate::projects::review_rounds::finding_for(&h.st.store, &h.t, &text);
            assert!(sent.contains("src/lib.rs:12") && !sent.contains(never), "{route}: {sent}");
        }
    }
}

/// A quotation of a finding keeps the file to fix, and gives no piece of a secret away. So does the
/// correction Council sends.
#[tokio::test(flavor = "multi_thread")]
async fn a_quotation_keeps_the_file_and_hides_the_secret() {
    for route in ROUTES {
        let h = Handoff::start(route).await;
        let mut fail = fixture::report(&h.spec, "FAIL", "Fails in /home/ana/council/src/lib.rs:12 with PASSWORD=Sommer2026blau");
        fail["findings"][0]["locations"] = json!(["src/lib.rs:12"]);
        h.verdict("FAIL", &fail).await.unwrap();
        let out = |text: &str| crate::projects::review_rounds::outgoing(&h.st.store, &h.t, text).unwrap();
        assert_eq!(out("fix the parser in src/lib.rs only."), "fix the parser in src/lib.rs only.", "{route}");
        assert_eq!(out("Fix /home/ana/council/src/lib.rs:12"), "Fix [withheld]/src/lib.rs:12", "{route}");
        for part in ["it ends with 2026blau", "it starts with Sommer2026", "it has mer2026 in it"] {
            let safe = out(part);
            assert!(safe.contains("[withheld]") && !safe.contains("2026"), "{route}: {safe}");
        }
        let sent = crate::projects::review_rounds::finding_for(&h.st.store, &h.t, &h.st.store.items(&h.t.id, None).unwrap().into_iter().find(|i| i.kind == "review").unwrap().text);
        assert!(sent.contains("[withheld]/src/lib.rs:12") && sent.contains("Where: src/lib.rs:12") && !sent.contains("ana") && !sent.contains("2026blau"), "{route}: {sent}");
        assert!(review_gate(&h.st, &h.t).await.is_err());
    }
}
