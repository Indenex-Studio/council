//! The board against a `gh` that remembers: cards, moves, retries and docs.
use super::*;
use crate::{paths::Paths, settings::Settings, store::{ProjectInput, Store}};
use serde_json::{json, Value};
use std::path::Path;

/// A small GitHub: issues, their labels, one board. Files named `fail-<words>` make that call fail.
const GH: &str = r#"#!/usr/bin/env python3
import json, os, sys
d = os.path.dirname(os.path.abspath(__file__)); a = sys.argv[1:]
open(d + '/log', 'a').write(json.dumps(a) + '\n')
def flag(n): return a[a.index(n) + 1] if n in a else None
def flags(n): return [a[i + 1] for i, x in enumerate(a) if x == n]
s = json.load(open(d + '/state.json'))
def save(): json.dump(s, open(d + '/state.json', 'w'))
what = '-'.join(a[:2])
lost = os.path.exists(d + '/lose-' + what)
if os.path.exists(d + '/fail-' + what): sys.exit(open(d + '/fail-' + what).read() or 'gh: no')
R = 'https://github.com/X/H/'
if what == 'issue-create':
    n = s['next']; s['next'] += 1
    s['issues'][str(n)] = {'title': flag('--title'), 'body': flag('--body'), 'labels': []}; save()
    if lost: sys.exit('connection lost')
    print(R + 'issues/%d' % n)
elif what == 'issue-list': print(json.dumps([{'number': int(n), 'body': i['body']} for n, i in s['issues'].items()]))
elif what == 'issue-edit':
    i = s['issues'][a[2]]; i['labels'] = [l for l in i['labels'] + flags('--add-label') if l not in flags('--remove-label')]; save()
elif what == 'label-list': print('[]')
elif what == 'project-item-add':
    n = flag('--url').split('/')[-1]; s['board'][n] = None; save(); print(json.dumps({'id': 'PVTI_' + n}))
elif what == 'project-item-edit': s['board'][flag('--id')[5:]] = flag('--single-select-option-id'); save()
elif what == 'pr-view': print(json.dumps({'state': s['pulls'][a[2].split('/')[-1]], 'url': a[2]}))
elif what == 'api-graphql':
    nodes = [{'id': 'PVTI_' + n, 'type': 'ISSUE', 'updatedAt': '2026-12-17T00:00:00Z', 'status': {'name': c, 'optionId': c} if c else None,
        'content': {'__typename': 'Issue', 'number': int(n), 'title': s['issues'][n]['title'], 'state': 'OPEN', 'url': R + 'issues/' + n, 'repository': {'nameWithOwner': 'x/h'},
        'assignees': {'nodes': []}, 'labels': {'nodes': [{'name': l} for l in s['issues'][n]['labels']]}}} for n, c in s['board'].items()]
    print(json.dumps({'data': {'repositoryOwner': {'projectV2': {'id': 'PVT_1', 'title': 'Game', 'url': 'https://github.com/orgs/X/projects/1',
        'field': {'id': 'F1', 'options': [{'id': c, 'name': c} for c in s['columns']]}, 'items': {'pageInfo': {'hasNextPage': False}, 'nodes': nodes}}}}}))
elif what != 'label-create': sys.exit('gh: not in the test')
"#;

struct Fix {
    dir: tempfile::TempDir,
    st: AppState,
    p: String,
}

fn fix(columns: &[&str]) -> Fix {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    std::fs::write(dir.path().join("gh.new"), GH).unwrap();
    std::fs::set_permissions(dir.path().join("gh.new"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(dir.path().join("gh.new"), dir.path().join("gh")).unwrap();
    std::fs::write(dir.path().join("state.json"), json!({"next": 41, "issues": {"7": {"title": "Old idea", "body": "", "labels": ["bug", "claimed", "Keep Me"]}}, "board": {"7": columns[0]}, "pulls": {}, "columns": columns}).to_string()).unwrap();
    let mut s = Settings::default();
    s.github_enabled = true;
    s.gh_path = dir.path().join("gh").to_string_lossy().into();
    let st = AppState::new(paths, Store::in_memory().unwrap(), s);
    let _ = st.sink_cell.set(Arc::new(|_, _| {}));
    let p = st.store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), github_repo: Some("X/H".into()), board: Some("X/1".into()), ..Default::default() }).unwrap().id;
    Fix { dir, st, p }
}

const FOUR: [&str; 4] = ["Todo", "In Progress", "Testing", "Done"];

impl Fix {
    fn path(&self) -> &Path { self.dir.path() }
    fn gh(&self) -> Value { serde_json::from_slice(&std::fs::read(self.path().join("state.json")).unwrap()).unwrap() }
    fn change(&self, f: impl FnOnce(&mut Value)) { let mut v = self.gh(); f(&mut v); std::fs::write(self.path().join("state.json"), v.to_string()).unwrap(); }
    fn calls(&self, what: &str) -> usize {
        std::fs::read_to_string(self.path().join("log")).unwrap_or_default().lines().filter(|l| { let a: Vec<String> = serde_json::from_str(l).unwrap(); a[..2].join("-") == what }).count()
    }
    async fn on(&self) { set(&self.st, &self.p, true, Columns::new()).await.unwrap(); }
    async fn pass(&self) {
        let c = self.st.store.conn();
        c.execute_batch("UPDATE plan_pulls SET checked_at=0; UPDATE plan_cards SET retry_at=0; UPDATE plan_projects SET retry_at=0; UPDATE board_cache SET fetched_at=0").unwrap();
        drop(c);
        let _ = sync::keep(&self.st, &self.p).await;
    }
    async fn plan(&self) -> Plan { get(&self.st, &self.p, false).await.unwrap() }
    async fn card(&self, n: i64) -> PlanCard { self.plan().await.cards.into_iter().find(|c| c.number == Some(n)).unwrap() }
    async fn feature(&self) -> i64 {
        add(&self.st, &self.p, NewCard { title: " Fishing  line ".into(), body: "Catch fish.".into(), category: Some("Programming".into()), tags: vec!["fishing".into(), "Fishing".into()], part: None }, "Coordinator", "Planned by the coordinator").await.unwrap().unwrap()
    }
    fn worker(&self, title: &str, issue: Option<i64>, profile: &str) -> String {
        let a = self.st.store.accounts().unwrap().first().map(|a| a.id.clone()).unwrap_or_else(|| self.st.store.add_account(crate::backends::BackendKind::Claude, "A", None).unwrap().id);
        let id = self.st.store.create_thread(&self.p, title, "do it", "claude", &a, None, profile, "user").unwrap().id;
        self.st.store.conn().execute("UPDATE threads SET issue=?2, updated_at=?3 WHERE id=?1", params![id, issue, now_ms() + 5]).unwrap();
        id
    }
    fn is(&self, id: &str, status: &str) { self.st.store.conn().execute("UPDATE threads SET status=?2, updated_at=?3 WHERE id=?1", params![id, status, now_ms() + 5]).unwrap(); }
}

#[test]
fn times() {
    assert_eq!(millis("1970-01-01T00:00:00Z"), 0);
    assert_eq!(millis("2024-02-29T12:30:05Z"), 1_709_209_805_000);
    assert_eq!(millis("2026-12-17T08:05:00Z"), 1_797_494_700_000);
    assert_eq!(millis(""), 0);
}

#[test]
fn kinds_and_tags_are_labels() {
    assert_eq!(labels(Some("Art"), &["birds".into(), " two  words ".into(), "art".into(), "Birds".into()]).unwrap(), ["art", "birds", "two words"]);
    for bad in ["cleared", "Hold", "lane: codex", "a,b", "-x"] {
        assert!(labels(None, &[bad.into()]).is_err(), "{bad}");
    }
    assert!(labels(Some("Quest"), &[]).is_err());
    assert_eq!(sorted_labels(&["claimed".into(), "bug".into(), "lane: claude".into(), "rain".into()]), (Some("Bug"), vec!["rain".into()]));
}

#[tokio::test]
async fn a_feature_goes_from_planned_to_completed() {
    let f = fix(&FOUR);
    f.on().await;
    let n = f.feature().await;
    assert_eq!(n, 41);
    let gh = f.gh();
    assert_eq!((gh["board"]["41"].as_str(), &gh["issues"]["41"]["labels"], gh["issues"]["41"]["title"].as_str()), (Some("Todo"), &json!(["programming", "fishing"]), Some("Fishing line")));
    let c = f.card(n).await;
    assert_eq!((c.lane, c.category, c.tags.clone(), c.reason.as_str()), (Some("planned"), Some("Programming"), vec!["fishing".to_string()], "Planned by the coordinator"));

    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    f.is(&w, "queued");
    f.pass().await;
    assert_eq!(f.calls("project-item-edit"), 1, "queued work is still planned");
    f.is(&w, "working");
    f.pass().await;
    let c = f.card(n).await;
    assert_eq!((c.lane, c.reason.as_str(), c.workers.len()), (Some("progress"), "T1 is working on it", 1));
    assert_eq!(f.gh()["board"]["41"], "In Progress");

    // A person's move stands while nothing new happens.
    let card = c.id.clone();
    move_to(&f.st, &f.p, &card, "planned", "You").await.unwrap();
    f.pass().await;
    assert_eq!((f.card(n).await.lane, f.gh()["board"]["41"].as_str()), (Some("planned"), Some("Todo")));

    f.is(&w, "idle");
    f.pass().await;
    assert_eq!((f.card(n).await.lane, f.gh()["board"]["41"].as_str()), (Some("testing"), Some("Testing")));
    // Its pull request is open, then merged. Closing the worker alone completes nothing.
    f.st.store.conn().execute("UPDATE threads SET pr_url='https://github.com/X/H/pull/52' WHERE id=?1", [&w]).unwrap();
    f.change(|v| v["pulls"]["52"] = json!("OPEN"));
    f.is(&w, "done");
    f.pass().await;
    assert_eq!(f.card(n).await.lane, Some("testing"));
    f.change(|v| v["pulls"]["52"] = json!("MERGED"));
    f.pass().await;
    let c = f.card(n).await;
    assert_eq!((c.lane, c.reason.as_str(), f.gh()["board"]["41"].as_str()), (Some("done"), "Pull request 52 was merged", Some("Done")));
    let (edits, asked) = (f.calls("project-item-edit"), f.calls("pr-view"));
    f.pass().await;
    assert_eq!((f.calls("project-item-edit"), f.calls("pr-view")), (edits, asked), "a merge is final");
    let log: Vec<String> = f.plan().await.log.into_iter().rev().map(|m| format!("{}: {}", m.by, m.text)).collect();
    assert_eq!(log, ["Coordinator: Added to Planned, tagged programming, fishing", "Council: Planned → In progress", "You: In progress → Planned", "Council: Planned → Testing", "Council: Testing → Completed"]);
    assert_eq!(f.gh()["board"]["7"], "Todo", "other cards stay");
}

#[tokio::test]
async fn off_moves_nothing_and_old_work_stays() {
    let f = fix(&FOUR);
    let w = f.worker("Old", Some(7), "edit_in_worktree");
    f.is(&w, "working");
    f.pass().await;
    assert_eq!(f.calls("project-item-edit"), 0);
    assert!(!f.plan().await.auto && prompt(&f.st, &f.p).is_none());
    f.st.store.conn().execute("UPDATE threads SET updated_at=5, started_at=5", []).unwrap();
    f.on().await;
    f.pass().await;
    assert_eq!((f.calls("project-item-edit"), f.calls("issue-create")), (0, 0));
    f.is(&w, "working");
    f.pass().await;
    assert_eq!(f.card(7).await.lane, Some("progress"), "until something happens to it");
    assert!(prompt(&f.st, &f.p).unwrap().contains("plan_feature"));
}

#[tokio::test]
async fn an_unanswered_creation_makes_one_issue() {
    let f = fix(&FOUR);
    f.on().await;
    std::fs::write(f.path().join("lose-issue-create"), "").unwrap();
    let card = NewCard { title: "Bees".into(), body: String::new(), category: None, tags: vec![], part: None };
    assert_eq!(add(&f.st, &f.p, card, "You", "You asked for it").await.unwrap(), None);
    let waiting = f.plan().await.cards.into_iter().find(|c| c.kind == "waiting").unwrap();
    assert!(waiting.waiting.unwrap().contains("connection lost") && waiting.lane == Some("planned"));
    std::fs::remove_file(f.path().join("lose-issue-create")).unwrap();
    f.pass().await;
    assert_eq!((f.calls("issue-create"), f.gh()["board"]["41"].as_str()), (1, Some("Todo")));
    let plan = f.plan().await;
    assert_eq!((plan.cards.len(), plan.cards.iter().filter(|c| c.waiting.is_some()).count()), (2, 0));
}

#[tokio::test]
async fn what_was_asked_for_is_finished_while_upkeep_is_off() {
    let f = fix(&FOUR);
    f.on().await;
    std::fs::write(f.path().join("fail-issue-create"), "no network").unwrap();
    let w = f.worker("Mend nets", None, "edit_in_worktree");
    f.is(&w, "working");
    f.pass().await;
    set(&f.st, &f.p, false, Columns::new()).await.unwrap();
    let card = NewCard { title: "Bees".into(), body: String::new(), category: None, tags: vec![], part: None };
    assert_eq!(add(&f.st, &f.p, card, "You", "You asked for it").await.unwrap(), None);
    std::fs::remove_file(f.path().join("fail-issue-create")).unwrap();
    // The heartbeat itself finds the project, though it is off.
    f.st.store.conn().execute("UPDATE plan_cards SET retry_at=0", []).unwrap();
    let Fix { dir, st, p } = f;
    let st = Arc::new(st);
    run(&st).await;
    let gh: Value = serde_json::from_slice(&std::fs::read(dir.path().join("state.json")).unwrap()).unwrap();
    assert_eq!((gh["issues"]["41"]["title"].as_str(), gh["board"]["41"].as_str()), (Some("Bees"), Some("Todo")));
    assert_eq!(gh["issues"].as_object().unwrap().len(), 2, "the worker's own card waits for the switch");
    assert_eq!(get(&st, &p, false).await.unwrap().cards.iter().filter(|c| c.waiting.is_some()).count(), 1);
}

#[tokio::test]
async fn labels_that_fail_come_later() {
    let f = fix(&FOUR);
    f.on().await;
    std::fs::write(f.path().join("fail-issue-edit"), "no labels today").unwrap();
    let n = f.feature().await;
    assert!(f.card(n).await.waiting.unwrap().contains("no labels today"));
    std::fs::remove_file(f.path().join("fail-issue-edit")).unwrap();
    f.pass().await;
    let c = f.card(n).await;
    assert_eq!((c.waiting, c.tags, f.calls("issue-create")), (None, vec!["fishing".to_string()], 1));
}

#[tokio::test]
async fn work_without_a_card_gets_one() {
    let f = fix(&FOUR);
    f.on().await;
    let w = f.worker("Mend  nets", None, "edit_in_worktree");
    let r = f.worker("Look around", None, "read_only");
    f.is(&w, "working");
    f.is(&r, "working");
    assert_eq!(card_of(&f.st, &f.p, &w).unwrap(), None);
    // Written before its card has a number.
    docs::write(&f.st, &f.p, docs::Write { id: None, title: Some("Nets"), text: Some("x"), note: None, cards: vec![], part: None, backend: "claude", by: "T1", thread: Some(&w) }).unwrap();
    f.pass().await;
    f.pass().await;
    assert_eq!((card_of(&f.st, &f.p, &w).unwrap(), card_of(&f.st, &f.p, &r).unwrap(), f.plan().await.docs[0].cards.clone()), (Some(41), None, vec![41]));
    let gh = f.gh();
    assert_eq!((gh["issues"].as_object().unwrap().len(), gh["issues"]["41"]["title"].as_str(), gh["board"]["41"].as_str()), (2, Some("Mend nets"), Some("In Progress")));
    assert!(!gh["issues"]["41"]["body"].as_str().unwrap().contains("do it"), "the task's text stays here");
    assert_eq!(f.card(41).await.workers.len(), 1);
}

#[tokio::test]
async fn a_board_without_testing_shows_it_here() {
    let f = fix(&["Backlog", "Doing", "Done"]);
    f.on().await;
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    f.is(&w, "idle");
    f.pass().await;
    let c = f.card(n).await;
    assert_eq!((c.lane, c.column.as_deref()), (Some("testing"), Some("Doing")));
    move_to(&f.st, &f.p, &c.id, "progress", "You").await.unwrap();
    assert_eq!(f.card(n).await.lane, Some("progress"));
    // Moved on GitHub: its column decides.
    f.change(|v| v["board"]["41"] = json!("Done"));
    get(&f.st, &f.p, true).await.unwrap();
    assert_eq!(f.card(n).await.lane, Some("done"));
}

#[tokio::test]
async fn what_is_missing_is_said() {
    let f = fix(&FOUR);
    std::fs::write(f.path().join("fail-api-graphql"), "your token has not been granted the required scopes").unwrap();
    assert!(f.plan().await.problem.unwrap().contains("gh auth refresh -s project"));
    assert!(set(&f.st, &f.p, true, Columns::new()).await.is_err());
    assert!(!auto(&f.st, &f.p));
    std::fs::remove_file(f.path().join("fail-api-graphql")).unwrap();
    f.on().await;
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    f.is(&w, "working");
    std::fs::write(f.path().join("fail-project-item-edit"), "Resource not accessible").unwrap();
    f.pass().await;
    let p = f.plan().await;
    assert!(p.problem.unwrap().contains("gh auth refresh") && p.board.is_some());
    assert_eq!(f.card(n).await.lane, Some("planned"), "not shown where GitHub doesn't have it");
    std::fs::remove_file(f.path().join("fail-project-item-edit")).unwrap();
    f.pass().await;
    assert_eq!((f.plan().await.problem, f.card(n).await.lane), (None, Some("progress")));
}

#[tokio::test]
async fn tags_leave_the_other_labels_alone() {
    let f = fix(&FOUR);
    f.plan().await;
    tag(&f.st, &f.p, |c| c.number == Some(7), Some("Art"), &["birds".into()], Some(&[]), "T1").await.unwrap();
    assert_eq!(f.gh()["issues"]["7"]["labels"], json!(["claimed", "Keep Me", "art", "birds"]));
    tag(&f.st, &f.p, |c| c.id == "PVTI_7", None, &["birds".into()], None, "You").await.unwrap();
    assert_eq!(f.gh()["issues"]["7"]["labels"], json!(["claimed", "birds"]));
    assert_eq!(f.card(7).await.tags, ["birds"]);
    tag(&f.st, &f.p, |c| c.number == Some(7), Some("Bug"), &[], Some(&[]), "T1").await.unwrap();
    tag(&f.st, &f.p, |c| c.number == Some(7), None, &["rain".into()], Some(&["birds".into()]), "T1").await.unwrap();
    assert_eq!(f.gh()["issues"]["7"]["labels"], json!(["claimed", "bug", "rain"]), "a kind that isn't given stays");
}

#[tokio::test]
async fn docs_are_checked_when_their_card_is_completed() {
    let f = fix(&FOUR);
    f.on().await;
    let n = f.feature().await;
    let w = |id: Option<&str>, text: Option<&str>| docs::write(&f.st, &f.p, docs::Write { id, title: Some("Fishing"), text, note: None, cards: vec![n], part: None, backend: "claude", by: "Coordinator", thread: None });
    let (id, v) = w(None, Some("# Fishing")).unwrap();
    assert_eq!(v, 1);
    let t = f.worker("Fishing", Some(n), "read_only");
    f.is(&t, "idle");
    f.pass().await;
    let d = f.plan().await.docs.remove(0);
    assert_eq!((f.card(n).await.lane, d.behind, d.cards.clone(), d.version), (Some("done"), Some(n), vec![n], 1));
    assert_eq!(w(Some(&id), None).unwrap().1, 1, "checked, and still right");
    assert_eq!(f.plan().await.docs[0].behind, None);
    assert_eq!(w(Some(&id), Some("# Fishing, again")).unwrap().1, 2);
    assert_eq!((docs::read(&f.st, &f.p, &id, 1).unwrap(), docs::read(&f.st, &f.p, &id, 2).unwrap()), ("# Fishing".into(), "# Fishing, again".into()));
    // Another project's doc can't be read or changed.
    let other = f.st.store.create_project(&ProjectInput { name: "O".into(), short: "o".into(), ..Default::default() }).unwrap().id;
    assert!(docs::read(&f.st, &other, &id, 1).is_err());
    assert!(get(&f.st, &other, false).await.unwrap().problem.unwrap().contains("no GitHub repository"));
}

#[tokio::test]
async fn the_design_model_is_a_tree() {
    use parts::{all, file_card, file_doc, remove, save, Change};
    let f = fix(&FOUR);
    f.plan().await;
    let part = |title: &str, parent: &str| save(&f.st, &f.p, Change { title: Some(title.into()), kind: Some("world".into()), parent: Some(parent.into()), ..Default::default() }, "Coordinator");
    let marsh = part("The marsh", "").unwrap();
    let ferry = part("The ferry", "the marsh").unwrap();
    let rope = part("The rope", &ferry).unwrap();
    assert!(part("the Ferry", &marsh).is_err(), "twice in one place");
    assert!(part("Bridge", "Nowhere").unwrap_err().to_string().contains("The marsh, The ferry"));
    let into = |id: &str, parent: &str| save(&f.st, &f.p, Change { id: Some(id.into()), parent: Some(parent.into()), ..Default::default() }, "You");
    assert!(into(&marsh, &rope).is_err() && into(&marsh, &marsh).is_err(), "not inside itself");
    save(&f.st, &f.p, Change { id: Some(ferry.clone()), summary: Some("Crosses at dusk.".into()), ..Default::default() }, "You").unwrap();
    let p = all(&f.st, &f.p).unwrap().into_iter().find(|p| p.id == ferry).unwrap();
    assert_eq!((p.title.as_str(), p.kind.as_str(), p.parent.as_deref(), p.summary.as_str()), ("The ferry", "World", Some(marsh.as_str()), "Crosses at dusk."));

    file_card(&f.st, &f.p, 7, "The ferry").unwrap();
    assert!(file_card(&f.st, &f.p, 99, "The ferry").is_err());
    let (doc, _) = docs::write(&f.st, &f.p, docs::Write { id: None, title: Some("Ferry"), text: Some("x"), note: None, cards: vec![], part: Some("The rope"), backend: "claude", by: "C", thread: None }).unwrap();
    assert_eq!(f.card(7).await.part.as_deref(), Some(ferry.as_str()));
    assert!(view(&f.st, &f.p).await.unwrap().contains("Crosses at dusk."));
    // What is in a part moves up when it goes.
    remove(&f.st, &f.p, &ferry).unwrap();
    assert_eq!(f.card(7).await.part.as_deref(), Some(marsh.as_str()));
    assert_eq!(all(&f.st, &f.p).unwrap().iter().find(|p| p.id == rope).unwrap().parent.as_deref(), Some(marsh.as_str()));
    remove(&f.st, &f.p, &rope).unwrap();
    assert_eq!(f.plan().await.docs[0].part.as_deref(), Some(marsh.as_str()));
    file_doc(&f.st, &f.p, &doc, "").unwrap();
    assert_eq!(f.plan().await.docs[0].part, None);
    // A card can be planned straight into a part, even before GitHub has it.
    let n = add(&f.st, &f.p, NewCard { title: "Lanterns".into(), body: String::new(), category: None, tags: vec![], part: Some("The marsh".into()) }, "Coordinator", "Planned").await.unwrap().unwrap();
    assert_eq!(f.card(n).await.part.as_deref(), Some(marsh.as_str()));
    let other = f.st.store.create_project(&ProjectInput { name: "O".into(), short: "o".into(), ..Default::default() }).unwrap().id;
    assert!(remove(&f.st, &other, &marsh).is_err() && file_doc(&f.st, &other, &doc, "").is_err());
}
