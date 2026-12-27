//! The merge robot's upkeep against a stand-in for GitHub that keeps its state in one JSON file.
use super::*;
use crate::projects::merge_keeper::run_at;
use serde_json::{json, Value};
use std::fs;

const GH: &str = r##"#!/usr/bin/env python3
import json, os, sys
d = os.path.dirname(os.path.abspath(__file__))
s = json.load(open(d + "/github.json"))
a = sys.argv[1:]
def write(line):
    open(d + "/writes", "a").write(line + "\n")
if a[:2] == ["pr", "list"]:
    assert a[a.index("--search") + 1] == "label:cleared"
    print(json.dumps(s["prs"]))
elif a[:2] == ["pr", "view"]:
    print(json.dumps(next(p for p in s["prs"] if p["url"] == a[2])))
elif a[0] == "api":
    method = a[a.index("--method") + 1]
    if method != "GET":
        write(method + " " + a[1] + " " + a[-1])
        if s.get("refuse"):
            sys.exit(s["refuse"])
        if method == "DELETE":
            for p in s["prs"]:
                if a[1] == f"repos/org/demo/issues/{p['number']}/labels/cleared":
                    p["labels"] = []
            json.dump(s, open(d + "/github.json", "w"))
    elif a[1] == "repos/org/demo":
        print(json.dumps({"full_name": "org/demo", "id": 1, "owner": {"login": "org"}, "default_branch": "main"}))
    elif a[1].startswith("repos/org/demo/actions/workflows?"):
        print(json.dumps({"workflows": s["workflows"]}))
    elif "event=schedule" in a[1]:
        print(json.dumps({"workflow_runs": s["runs"]}))
    else:
        print(json.dumps({"workflow_runs": []}))
else:
    sys.exit("unexpected " + " ".join(a))
"##;

const MINUTE: i64 = 60_000;
/// 2026-12-26T12:00:00Z, when the checks of `pr` ended.
const NOON: i64 = 1_798_286_400_000;

fn pr(number: i64, conclusion: &str) -> Value {
    json!({"number": number, "url": format!("https://github.com/org/demo/pull/{number}"), "title": "Work", "state": "OPEN", "isDraft": false,
        "baseRefName": "main", "headRefOid": format!("{number:040}"), "labels": [{"name": "cleared"}], "mergeable": "MERGEABLE",
        "statusCheckRollup": [{"__typename": "CheckRun", "workflowName": "Build", "name": "Build and test", "status": "COMPLETED", "conclusion": conclusion,
            "startedAt": "2026-12-26T11:00:00Z", "completedAt": "2026-12-26T12:00:00Z"}]})
}

struct Demo {
    d: tempfile::TempDir,
    st: Arc<AppState>,
    sink: Sink,
    project: Project,
    github: Value,
}

fn demo(prs: Vec<Value>) -> Demo {
    let (d, st, sink, project) = web_fixture();
    fs::write(d.path().join("fake"), GH).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.github_confirm_writes = false;
        s.autonomous_handoffs = true;
    }
    if st.store.seat_thread(&project.id, "coordinator").unwrap().is_none() {
        st.store.insert_thread(&project.id, "Coordinator", "coordinate", "claude", "a", None, "read_only", "user", "coordinator", false).unwrap();
    }
    let github = json!({"prs": prs, "runs": [], "workflows": [{"id": 5, "state": "active", "path": ".github/workflows/auto-merge.yml"}]});
    Demo { d, st, sink, project, github }
}

impl Demo {
    async fn at(&self, minutes: i64) {
        fs::write(self.d.path().join("github.json"), self.github.to_string()).unwrap();
        run_at(&self.st, &self.sink, NOON + minutes * MINUTE).await;
    }

    fn writes(&self) -> Vec<String> {
        fs::read_to_string(self.d.path().join("writes")).unwrap_or_default().lines().map(String::from).collect()
    }

    fn notes(&self) -> Vec<String> {
        let c = self.st.store.conn();
        let mut q = c.prepare("SELECT text FROM coordinator_notes WHERE project_id=?1 ORDER BY rowid").unwrap();
        let found = q.query_map([&self.project.id], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        found
    }
}

const PASS: &str = "POST repos/org/demo/actions/workflows/5/dispatches ref=main";

fn update(number: i64) -> String {
    format!("PUT repos/org/demo/pulls/{number}/update-branch expected_head_sha={number:040}")
}

#[tokio::test]
async fn a_stuck_pull_request_gets_passes_then_main_then_one_report() {
    let mut x = demo(vec![pr(7, "FAILURE")]);
    x.at(0).await;
    assert!(x.writes().is_empty());
    x.at(20).await;
    assert_eq!(x.writes(), [PASS]);
    x.at(40).await;
    assert_eq!(x.writes().len(), 1, "one pass in half an hour");
    x.at(50).await;
    assert_eq!(x.writes(), [PASS, PASS]);
    x.at(120).await;
    assert_eq!(x.writes()[2..], [update(7)]);
    assert!(x.notes()[0].contains("merge main into") && x.notes()[0].contains("Build and test"), "{:?}", x.notes());
    // The new commit fails the same way.
    x.github["prs"][0]["headRefOid"] = json!("b".repeat(40));
    x.at(130).await;
    x.at(400).await;
    assert!(x.notes().len() == 2 && x.notes()[1].contains("also after the main branch was merged in"), "{:?}", x.notes());
    let writes = x.writes().len();
    // A restart changes nothing: this commit is settled.
    x.st.claude_polls.lock().unwrap().clear();
    x.at(3000).await;
    assert_eq!((x.writes().len(), x.notes().len()), (writes, 2));
}

#[tokio::test]
async fn pull_requests_that_dont_wait_for_the_robot_are_left_alone() {
    let with = |key: &str, value: Value| { let mut p = pr(7, "FAILURE"); p[key] = value; p };
    let running = json!([{"__typename": "CheckRun", "workflowName": "Build", "name": "Build and test", "status": "IN_PROGRESS", "conclusion": "", "startedAt": "2026-12-26T11:00:00Z"}]);
    for p in [
        with("labels", json!([{"name": "cleared"}, {"name": "hold"}])), with("labels", json!([])), with("title", json!("DO NOT MERGE: work")),
        with("isDraft", json!(true)), with("baseRefName", json!("feature")), with("state", json!("MERGED")), with("statusCheckRollup", running),
    ] {
        let x = demo(vec![p.clone()]);
        for m in [0, 30, 200, 350] {
            x.at(m).await;
        }
        assert!(x.writes().is_empty() && x.notes().is_empty(), "{p}");
    }
}

#[tokio::test]
async fn nothing_is_written_when_council_has_to_ask_first() {
    let turn: [fn(&mut crate::settings::Settings); 3] = [|s| s.github_confirm_writes = true, |s| s.autonomous_handoffs = false, |s| s.github_enabled = false];
    for change in turn {
        let x = demo(vec![pr(7, "FAILURE")]);
        change(&mut x.st.settings.write().unwrap());
        for m in [0, 30, 200] {
            x.at(m).await;
        }
        assert!(x.writes().is_empty() && x.notes().is_empty());
    }
}

#[tokio::test]
async fn only_two_pull_requests_get_main_at_a_time() {
    let x = demo((1..=5).map(|n| pr(n, "FAILURE")).collect());
    x.at(0).await;
    x.at(130).await;
    assert_eq!(x.writes(), [update(1), update(2)]);
    x.at(165).await;
    assert_eq!(x.writes()[2..], [update(3), update(4)]);
}

#[tokio::test]
async fn a_working_worker_keeps_its_branch_to_itself() {
    let x = demo(vec![pr(7, "FAILURE")]);
    let t = x.st.store.create_thread(&x.project.id, "Work", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
    x.st.store.conn().execute("UPDATE threads SET status='working', pr_url='https://github.com/org/demo/pull/7' WHERE id=?1", [&t.id]).unwrap();
    x.at(0).await;
    x.at(130).await;
    assert!(x.writes().is_empty());
    x.st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
    x.at(140).await;
    assert_eq!(x.writes(), [update(7)]);
}

#[tokio::test]
async fn a_robot_that_is_running_or_missing_or_broken() {
    // Its own pass a moment ago.
    let mut x = demo(vec![pr(7, "SUCCESS")]);
    let run = |id: i64, at: &str, status: &str, conclusion: &str| json!({"id": id, "created_at": at, "status": status, "conclusion": conclusion, "html_url": format!("run-{id}")});
    x.at(0).await;
    x.github["runs"] = json!([run(1, "2026-12-26T12:15:00Z", "completed", "success")]);
    x.at(30).await;
    assert!(x.writes().is_empty());
    // One that no runner takes is said once, and no other is started.
    x.github["runs"] = json!([run(2, "2026-12-26T12:40:00Z", "queued", "")]);
    x.at(60).await;
    assert!(x.notes().is_empty());
    x.at(110).await;
    x.at(120).await;
    assert!(x.writes().is_empty() && x.notes().len() == 1 && x.notes()[0].contains("run-2"), "{:?}", x.notes());
    // Failing ones are said once, and it is still tried.
    x.github["runs"] = json!([run(5, "2026-12-26T12:50:00Z", "completed", "failure"), run(4, "2026-12-26T12:45:00Z", "completed", "failure"), run(3, "2026-12-26T12:44:00Z", "completed", "failure")]);
    x.at(130).await;
    x.at(165).await;
    assert_eq!((x.writes(), x.notes().len()), (vec![PASS.to_owned(), PASS.to_owned()], 2));

    // No active robot: the coordinator is told that nothing merges it.
    let mut x = demo(vec![pr(7, "SUCCESS")]);
    x.github["workflows"][0]["state"] = json!("disabled_manually");
    x.at(0).await;
    x.at(60).await;
    x.at(180).await;
    x.at(190).await;
    assert!(x.writes().is_empty() && x.notes().len() == 1 && x.notes()[0].contains("no active auto-merge workflow"), "{:?}", x.notes());
}

#[tokio::test]
async fn an_update_github_refuses_is_reported_and_one_it_missed_is_tried_again() {
    let mut x = demo(vec![pr(7, "FAILURE")]);
    x.at(0).await;
    x.github["refuse"] = json!("HTTP 503");
    x.at(130).await;
    assert!(x.notes().is_empty());
    x.github["refuse"] = json!("merge conflict between base and head (HTTP 422)");
    x.at(140).await;
    assert_eq!(x.writes(), [update(7), update(7)]);
    assert!(x.notes().len() == 1 && x.notes()[0].contains("merge conflict"), "{:?}", x.notes());
    x.at(150).await;
    assert_eq!(x.writes().len(), 2);
}

#[tokio::test]
async fn a_worker_of_another_project_with_the_same_repository_counts() {
    let x = demo(vec![pr(7, "FAILURE")]);
    let mut input = project_input(&x.project);
    input.name = "Second".into();
    input.short = "second".into();
    let second = x.st.store.create_project(&input).unwrap();
    x.st.store.insert_thread(&second.id, "Coordinator", "coordinate", "claude", "a", None, "read_only", "user", "coordinator", false).unwrap();
    let t = x.st.store.create_thread(&second.id, "Work", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
    x.st.store.conn().execute("UPDATE threads SET status='working', pr_url='https://github.com/org/demo/pull/7' WHERE id=?1", [&t.id]).unwrap();
    x.at(0).await;
    x.at(130).await;
    assert!(x.writes().is_empty());
    x.st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
    x.at(140).await;
    assert_eq!(x.writes(), [update(7)]);
    let told: i64 = x.st.store.conn().query_row("SELECT count(*) FROM coordinator_notes WHERE project_id=?1", [&second.id], |r| r.get(0)).unwrap();
    assert!(told == 1 && x.notes().is_empty(), "its own coordinator hears about it");
}

fn worker(x: &Demo, project: &str, url: &str, status: &str) -> Thread {
    let t = x.st.store.create_thread(project, "Work", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
    x.st.store.conn().execute("UPDATE threads SET status=?3, pr_url=?2 WHERE id=?1", [&t.id, url, status]).unwrap();
    x.st.store.thread(&t.id).unwrap()
}

#[tokio::test]
async fn a_worker_of_a_second_project_keeps_its_branch() {
    let x = demo(vec![pr(7, "FAILURE")]);
    let mut input = project_input(&x.project);
    input.name = "zz second".into();
    input.short = "zz".into();
    let second = x.st.store.create_project(&input).unwrap();
    worker(&x, &second.id, "https://github.com/org/demo/pull/7", "working");
    x.at(0).await;
    x.at(130).await;
    assert!(x.writes().is_empty(), "{:?}", x.writes());
}

#[tokio::test]
async fn a_worker_with_another_spelling_of_the_repo_keeps_its_branch() {
    let x = demo(vec![pr(7, "FAILURE")]);
    worker(&x, &x.project.id, "https://github.com/Org/Demo/pull/7", "working");
    x.at(0).await;
    x.at(130).await;
    assert!(x.writes().is_empty(), "{:?}", x.writes());
}

#[tokio::test]
async fn a_report_without_a_coordinator_is_kept() {
    let mut x = demo(vec![pr(7, "FAILURE")]);
    x.github["prs"][0]["mergeable"] = json!("CONFLICTING");
    x.st.store.conn().execute("DELETE FROM threads WHERE kind='coordinator'", []).unwrap();
    x.at(0).await;
    x.at(130).await;
    x.st.store.insert_thread(&x.project.id, "Coordinator", "coordinate", "claude", "a", None, "read_only", "user", "coordinator", false).unwrap();
    for m in [140, 300, 3000] { x.at(m).await; }
    assert_eq!(x.notes().len(), 1);
}

#[tokio::test]
async fn checks_no_runner_takes_dont_repeat_updates() {
    let mut x = demo(vec![pr(7, "FAILURE")]);
    x.at(0).await;
    x.at(125).await;
    let day = 24 * 60;
    let mut at = 125;
    for n in 1..=6 {
        // The new commit's checks wait for a runner until GitHub cancels them after 24 hours.
        x.github["prs"][0]["headRefOid"] = json!(format!("{n:040x}").replace('0', "c"));
        x.github["prs"][0]["statusCheckRollup"] = json!([{"__typename": "CheckRun", "workflowName": "Build", "name": "Build and test", "status": "QUEUED", "conclusion": ""}]);
        x.at(at + 5).await;
        x.at(at + day).await;
        x.github["prs"][0]["statusCheckRollup"] = json!([{"__typename": "CheckRun", "workflowName": "Build", "name": "Build and test", "status": "COMPLETED", "conclusion": "CANCELLED", "startedAt": "2026-12-26T11:00:00Z", "completedAt": "2026-12-26T12:00:00Z"}]);
        at += day + 5;
        x.at(at).await;
    }
    let updates = x.writes().iter().filter(|w| w.contains("update-branch")).count();
    assert!(updates <= 2, "{updates} updates; notes: {:#?}", x.notes());
}

#[tokio::test]
async fn a_turned_down_commit_gets_no_help() {
    let x = demo(vec![pr(7, "FAILURE")]);
    let t = worker(&x, &x.project.id, "https://github.com/org/demo/pull/7", "done");
    crate::projects::autopilot::turn_down(&x.st, &t.id, &format!("{:040}", 7), "review");
    for m in [0, 30, 130] { x.at(m).await; }
    assert_eq!(x.writes(), [off(7)], "only loses the label, once");
}

#[tokio::test]
async fn work_that_the_coordinator_holds_gets_no_help() {
    let x = demo(vec![pr(7, "FAILURE")]);
    let t = worker(&x, &x.project.id, "https://github.com/org/demo/pull/7", "done");
    crate::projects::auto_publish::set_aside(&x.st, &t.id, "later").unwrap();
    for m in [0, 30, 130] { x.at(m).await; }
    assert!(x.writes().iter().all(|w| *w == off(7)), "{:?}", x.writes());
    crate::projects::auto_publish::release(&x.st, &t.id).unwrap();
    let before = x.writes().len();
    for m in [140, 260] { x.at(m).await; }
    assert_eq!(x.writes()[before..], [update(7)]);
}

fn off(number: i64) -> String {
    format!("DELETE repos/org/demo/issues/{number}/labels/cleared DELETE")
}

/// GitHub was away when the label had to come off.
#[tokio::test]
async fn held_work_loses_the_label_before_a_pass_for_another() {
    let x = demo(vec![pr(7, "FAILURE"), pr(8, "SUCCESS")]);
    let t = worker(&x, &x.project.id, "https://github.com/org/demo/pull/8", "done");
    let head = format!("{:040}", 8);
    crate::projects::autopilot::settle(&x.st, &t.id, &head);
    crate::projects::auto_publish::set_aside(&x.st, &t.id, "the user said wait").unwrap();
    x.at(0).await;
    x.at(30).await;
    assert_eq!(x.writes(), [off(8), off(8), PASS.into()]);
    assert!(x.notes()[0].contains("on hold (the user said wait)"), "{:?}", x.notes());
    assert!(!crate::projects::autopilot::cleared(&x.st, &t.id, &head), "nobody else took it off");
}

#[tokio::test]
async fn a_turned_down_commit_loses_the_label_once_before_a_pass_for_another() {
    let mut x = demo(vec![pr(7, "FAILURE"), pr(8, "SUCCESS")]);
    let t = worker(&x, &x.project.id, "https://github.com/org/demo/pull/8", "done");
    crate::projects::autopilot::turn_down(&x.st, &t.id, &format!("{:040}", 8), "review");
    x.github["refuse"] = json!("HTTP 500");
    x.at(0).await;
    x.at(30).await;
    assert_eq!(x.writes(), [off(8), off(8)], "no pass while it is on");
    assert!(x.notes().is_empty());
    x.github.as_object_mut().unwrap().remove("refuse");
    x.at(35).await;
    assert_eq!(x.writes()[2..], [off(8)]);
    // `at` puts it back, as somebody who means it would.
    x.at(60).await;
    assert_eq!(x.writes()[3..], [PASS.to_owned()]);
    assert!(x.notes().len() == 1 && x.notes()[0].contains("was turned down"), "{:?}", x.notes());
}

/// The same commit can be turned down for one worker and cleared for the one that took over.
#[tokio::test]
async fn a_commit_cleared_for_another_worker_keeps_the_label() {
    let x = demo(vec![pr(8, "SUCCESS")]);
    let head = format!("{:040}", 8);
    let url = "https://github.com/org/demo/pull/8";
    let old = worker(&x, &x.project.id, url, "done");
    let new = worker(&x, &x.project.id, url, "done");
    crate::projects::autopilot::turn_down(&x.st, &old.id, &head, "review");
    crate::projects::autopilot::settle(&x.st, &new.id, &head);
    for m in [0, 30] { x.at(m).await; }
    assert!(!x.writes().contains(&off(8)), "{:?}", x.writes());
}

/// It stops every pass of the repository, so somebody has to hear of it.
#[tokio::test]
async fn a_label_that_doesnt_come_off_is_said_once_a_day() {
    for refusal in ["Resource not accessible by integration (HTTP 403)", "HTTP 503"] {
        let mut x = demo(vec![pr(7, "FAILURE"), pr(8, "SUCCESS")]);
        let t = worker(&x, &x.project.id, "https://github.com/org/demo/pull/8", "done");
        crate::projects::auto_publish::set_aside(&x.st, &t.id, "later").unwrap();
        x.github["refuse"] = json!(refusal);
        for m in [0, 30] { x.at(m).await; }
        assert!(x.notes().is_empty(), "{refusal}: it may pass");
        for m in (60..1440).step_by(60) { x.at(m).await; }
        assert!(x.notes().len() == 1 && x.notes()[0].contains("can't take `cleared` off"), "{refusal}: {:?}", x.notes());
        x.at(1500).await;
        assert_eq!(x.notes().len(), 2, "{refusal}");
        assert!(x.writes().iter().all(|w| *w == off(8)), "{:?}", x.writes());
    }
}

/// The pass that another pull request needs would merge a player report's fix along with it.
#[tokio::test]
async fn a_fix_that_waits_for_the_users_yes_loses_the_label_before_any_pass() {
    let mut x = demo(vec![pr(7, "FAILURE"), pr(8, "SUCCESS")]);
    let t = worker(&x, &x.project.id, "https://github.com/org/demo/pull/8", "done");
    crate::projects::player_reports::all(&x.st, &x.project.id, "org/demo").unwrap();
    x.st.store.conn().execute("INSERT INTO player_reports(project_id,repo,number,title,state,thread_id,created_at) VALUES(?1,'org/demo',6,'F8: a','started',?2,1)", [&x.project.id, &t.id]).unwrap();
    x.st.store.conn().execute("UPDATE threads SET issue=6, created_by='coordinator' WHERE id=?1", [&t.id]).unwrap();
    // While GitHub refuses to take the label off, nothing starts the robot.
    x.github["refuse"] = json!("HTTP 500");
    x.at(30).await;
    assert_eq!(x.writes(), [off(8)]);
    x.github.as_object_mut().unwrap().remove("refuse");
    x.at(40).await;
    x.at(60).await;
    assert_eq!(x.writes(), [off(8), off(8), off(8), PASS.into()], "only then the pass for the other one");
    // Alone it gets neither a pass nor main, however often somebody puts the label back.
    x.github["prs"] = json!([pr(8, "FAILURE")]);
    for m in [100, 200, 400] { x.at(m).await; }
    assert!(x.writes()[4..].iter().all(|w| *w == off(8)) && x.writes().len() == 7, "{:?}", x.writes());
    // The user's yes, as `answered` stores it.
    x.st.store.conn().execute("INSERT INTO player_report_cards(thread_id,card,sha,ok_at) VALUES(?1,'card','a',1)", [&t.id]).unwrap();
    x.at(440).await;
    x.at(470).await;
    assert_eq!(x.writes()[7..], [PASS.to_owned()]);
}

#[tokio::test]
async fn checks_that_never_end_are_said_once_and_a_rerun_counts_again() {
    let mut x = demo(vec![pr(7, "FAILURE")]);
    x.github["prs"][0]["statusCheckRollup"][0]["status"] = json!("QUEUED");
    for m in [0, 300, 370, 800] { x.at(m).await; }
    assert!(x.writes().is_empty() && x.notes().len() == 1 && x.notes()[0].contains("no runner"), "{:?}", x.notes());

    let mut x = demo(vec![pr(7, "FAILURE")]);
    x.github["prs"][0]["mergeable"] = json!("CONFLICTING");
    for m in [0, 130] { x.at(m).await; }
    assert_eq!(x.notes().len(), 1);
    x.github["prs"][0]["mergeable"] = json!("MERGEABLE");
    x.at(200).await;
    assert!(x.writes().is_empty());
    let check = &mut x.github["prs"][0]["statusCheckRollup"][0];
    check["conclusion"] = json!("SUCCESS");
    check["completedAt"] = json!("2026-12-26T16:00:00Z");
    for m in [270, 300] { x.at(m).await; }
    assert_eq!(x.writes(), [PASS]);
}
