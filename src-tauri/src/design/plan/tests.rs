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
if os.path.exists(d + '/fail-api') and what.startswith('api-repos'): sys.exit('error connecting to api.github.com')
lost = os.path.exists(d + '/lose-' + what)
if '/' not in what and os.path.exists(d + '/fail-' + what): sys.exit(open(d + '/fail-' + what).read() or 'gh: no')
R = 'https://github.com/X/H/'
if what == 'issue-create':
    n = s['next']; s['next'] += 1
    s['issues'][str(n)] = {'title': flag('--title'), 'body': flag('--body'), 'labels': []}; save()
    if lost: sys.exit('connection lost')
    print(R + 'issues/%d' % n)
elif what == 'issue-list': print(json.dumps([{'number': int(n), 'body': i['body']} for n, i in s['issues'].items()]))
elif what == 'issue-edit':
    i = s['issues'][a[2]]; i['labels'] = [l for l in i['labels'] + flags('--add-label') if l not in flags('--remove-label')]; save()
elif what in ('issue-close', 'issue-reopen'): s['issues'][a[2]]['state'] = 'CLOSED' if a[1] == 'close' else 'OPEN'; save()
elif what == 'label-list': print('[]')
elif what == 'pr-list': print(json.dumps([dict({'title': 'PR', 'url': R + 'pull/%d' % p['number'], 'isDraft': False, 'headRefName': 'b%d' % p['number'], 'body': '', 'mergedAt': None, 'author': {'is_bot': False}, 'isCrossRepository': False}, **p) for p in s.get('prs', []) if p['state'] == flag('--state').upper()]))
elif what.endswith('/sub_issues'): s['issues'][flag('-F').split('=')[1]]['parent'] = int(a[1].split('/')[-2]); save()
elif what.endswith('/sub_issue'): del s['issues'][flag('-F').split('=')[1]]['parent']; save()
elif what.startswith('api-repos/X/H/issues/') and what.endswith('/parent'): print(s['issues'][a[1].split('/')[-2]].get('parent') or sys.exit('gh: Not Found'))
elif what.startswith('api-repos/X/H/issues/'): print(a[1].split('/')[-1])
elif what == 'project-item-add':
    n = flag('--url').split('/')[-1]; s['board'][n] = None; save(); print(json.dumps({'id': 'PVTI_' + n}))
elif what == 'project-item-edit': s['board'][flag('--id')[5:]] = flag('--single-select-option-id'); save()
elif what == 'pr-view': print(json.dumps({'state': s['pulls'][a[2].split('/')[-1]], 'url': a[2]}))
elif what == 'api-graphql' and any('CLOSED_EVENT' in x for x in a):
    n = [x for x in a if x.startswith('number=')][0][7:]
    print(json.dumps({'data': {'repository': {'issue': {'timelineItems': {'nodes': [{'closer': {'__typename': s['issues'][n].get('closer', 'PullRequest')} if s['issues'][n].get('closer', 'PullRequest') else None}]}}}}}))
elif what == 'api-graphql':
    nodes = [{'id': 'PVTI_' + n, 'type': 'ISSUE', 'updatedAt': '2026-12-17T00:00:00Z', 'status': {'name': c, 'optionId': c} if c else None,
        'content': {'__typename': 'Issue' if n in s['issues'] else 'PullRequest', 'number': int(n), 'title': s['issues'].get(n, {}).get('title', 'PR'), 'state': s['issues'].get(n, {}).get('state', 'OPEN'), 'url': R + ('issues/' if n in s['issues'] else 'pull/') + n,
        'parent': {'number': s['issues'][n]['parent'], 'repository': {'nameWithOwner': 'x/h'}} if s['issues'].get(n, {}).get('parent') else None, 'repository': {'nameWithOwner': 'x/h'},
        'assignees': {'nodes': []}, 'labels': {'nodes': [{'name': l} for l in s['issues'].get(n, {}).get('labels', [])]}}} for n, c in s['board'].items()]
    print(json.dumps({'data': {'repositoryOwner': {'projectV2': {'id': 'PVT_1', 'title': 'Game', 'url': 'https://github.com/orgs/X/projects/1',
        'field': {'id': 'F1', 'options': [{'id': c, 'name': c} for c in s['columns']]}, 'items': {'pageInfo': {'hasNextPage': False}, 'nodes': nodes}}}}}))
elif what.startswith('api-repos/X/H/activity'): print(json.dumps(s.get('activity', [])[:100]))
elif what == 'api---paginate' and '/activity?' in a[2]:
    for i in range(0, len(s['activity']), 100): print(json.dumps(s['activity'][i:i+100]))
elif what.startswith('api-repos/X/H/issues?state=closed&since='): print(json.dumps(s.get('closed', [])))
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
        c.execute_batch("UPDATE plan_pulls SET checked_at=0; UPDATE plan_cards SET retry_at=0; UPDATE plan_projects SET retry_at=0, outside_at=max(0, outside_at-200000); UPDATE board_cache SET fetched_at=0").unwrap();
        drop(c);
        let _ = sync::keep(&self.st, &self.p).await;
    }
    async fn plan(&self) -> Plan { get(&self.st, &self.p, false).await.unwrap() }
    async fn card(&self, n: i64) -> PlanCard { self.plan().await.cards.into_iter().find(|c| c.number == Some(n)).unwrap() }
    async fn feature(&self) -> i64 {
        add(&self.st, &self.p, NewCard { title: " Fishing  line ".into(), body: "Catch fish.".into(), category: Some("Programming".into()), tags: vec!["fishing".into(), "Fishing".into()], part: None, under: None }, "Coordinator", "Planned by the coordinator").await.unwrap().unwrap()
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
    let card = NewCard { title: "Bees".into(), body: String::new(), category: None, tags: vec![], part: None, under: None };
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
    let card = NewCard { title: "Bees".into(), body: String::new(), category: None, tags: vec![], part: None, under: None };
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
    // Looking into it builds nothing. A pull request, or a design's own text, completes a card.
    let t = f.worker("Fishing", Some(n), "read_only");
    f.is(&t, "idle");
    f.pass().await;
    let c = f.card(n).await;
    assert_eq!((c.lane, c.reason.as_str(), f.plan().await.docs[0].behind), (Some("planned"), "T1 looked into it. Nothing has been built yet", None));
    tag(&f.st, &f.p, |c| c.number == Some(n), Some("Design"), &[], Some(&[]), "You").await.unwrap();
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
    let n = add(&f.st, &f.p, NewCard { title: "Lanterns".into(), body: String::new(), category: None, tags: vec![], part: Some("The marsh".into()), under: None }, "Coordinator", "Planned").await.unwrap().unwrap();
    assert_eq!(f.card(n).await.part.as_deref(), Some(marsh.as_str()));
    let other = f.st.store.create_project(&ProjectInput { name: "O".into(), short: "o".into(), ..Default::default() }).unwrap().id;
    assert!(remove(&f.st, &other, &marsh).is_err() && file_doc(&f.st, &other, &doc, "").is_err());
}

#[tokio::test]
async fn one_card_that_fails_holds_up_no_other() {
    let f = fix(&FOUR);
    f.on().await;
    let gh = std::fs::read_to_string(f.path().join("gh")).unwrap().replace("n = flag('--url').split('/')[-1]; s['board']", "n = flag('--url').split('/')[-1]\n    if n == '99': sys.exit('not found')\n    s['board']");
    std::fs::write(f.path().join("gh.new"), gh).unwrap();
    std::fs::set_permissions(f.path().join("gh.new"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::rename(f.path().join("gh.new"), f.path().join("gh")).unwrap();
    let bad = f.worker("Gone", Some(99), "edit_in_worktree");
    f.is(&bad, "working");
    let mut cards = vec![];
    for _ in 0..4 {
        let n = f.feature().await;
        let w = f.worker("W", Some(n), "edit_in_worktree");
        f.is(&w, "working");
        cards.push(n);
    }
    f.pass().await;
    f.pass().await;
    let gh = f.gh();
    assert!(cards.iter().all(|n| gh["board"][n.to_string()] == "In Progress"));
    let p = f.plan().await;
    assert_eq!(p.problem, None);
    let said: Vec<&Move> = p.log.iter().filter(|m| m.number == Some(99)).collect();
    assert!(said.len() == 1 && said[0].why.contains("not found"), "said once");
}

#[tokio::test]
async fn cards_follow_the_project_to_another_board() {
    let f = fix(&FOUR);
    f.on().await;
    let (n, by_hand) = (f.feature().await, f.feature().await);
    for n in [n, by_hand] {
        let w = f.worker("Fishing", Some(n), "edit_in_worktree");
        f.is(&w, "working");
    }
    f.pass().await;
    let id = f.card(by_hand).await.id;
    move_to(&f.st, &f.p, &id, "planned", "You").await.unwrap();
    f.st.store.conn().execute("UPDATE projects SET board='X/2'", []).unwrap();
    f.change(|v| v["board"] = json!({}));
    f.pass().await;
    f.pass().await;
    get(&f.st, &f.p, true).await.unwrap();
    assert_eq!(f.gh()["board"], json!({"41": "In Progress", "42": "Todo"}), "a person's move goes with it");
    assert_eq!(f.plan().await.cards.len(), 2);
}

#[tokio::test]
async fn an_issue_that_was_moved_before_its_number_was_known() {
    let f = fix(&FOUR);
    f.on().await;
    std::fs::write(f.path().join("lose-issue-create"), "").unwrap();
    add(&f.st, &f.p, NewCard { title: "Bees".into(), body: String::new(), category: Some("Art".into()), tags: vec![], part: None, under: None }, "You", "").await.unwrap();
    std::fs::remove_file(f.path().join("lose-issue-create")).unwrap();
    f.change(|v| v["board"]["41"] = json!("Todo"));
    get(&f.st, &f.p, true).await.unwrap();
    move_to(&f.st, &f.p, "PVTI_41", "progress", "You").await.unwrap();
    f.pass().await;
    let p = f.plan().await;
    assert_eq!((p.cards.iter().filter(|c| c.waiting.is_some()).count(), p.cards.iter().filter(|c| c.title == "Bees").count()), (0, 1));
    assert_eq!((f.card(41).await.lane, f.gh()["issues"]["41"]["labels"].clone()), (Some("progress"), json!(["art"])));
}

#[tokio::test]
async fn a_worker_given_more_after_the_merge_is_at_work_again() {
    let f = fix(&FOUR);
    f.on().await;
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    f.st.store.conn().execute("UPDATE threads SET pr_url='https://github.com/X/H/pull/52' WHERE id=?1", [&w]).unwrap();
    f.change(|v| v["pulls"]["52"] = json!("MERGED"));
    for (status, lane) in [("done", "done"), ("working", "progress"), ("done", "done")] {
        f.is(&w, status);
        f.pass().await;
        assert_eq!(f.card(n).await.lane, Some(lane));
    }
}

#[tokio::test]
async fn unread_pull_requests_leave_room_for_others() {
    let f = fix(&FOUR);
    f.on().await;
    for i in 0..13 {
        let n = f.feature().await;
        let w = f.worker("W", Some(n), "edit_in_worktree");
        f.st.store.conn().execute("UPDATE threads SET pr_url=?2 WHERE id=?1", params![w, format!("https://github.com/X/H/pull/{}", 100 + i)]).unwrap();
        f.is(&w, "done");
    }
    // Only the last one can be read.
    f.change(|v| v["pulls"]["112"] = json!("MERGED"));
    sync::keep(&f.st, &f.p).await.unwrap();
    sync::keep(&f.st, &f.p).await.unwrap();
    assert_eq!(f.card(53).await.lane, Some("done"));
}

#[tokio::test]
async fn a_change_doesnt_undo_what_was_read_meanwhile() {
    let f = fix(&FOUR);
    f.plan().await;
    let p = place(&f.st, &f.p).unwrap();
    let mut old = known(&f.st, &p).unwrap().unwrap();
    f.change(|v| { v["board"]["7"] = json!("Done"); v["issues"]["8"] = json!({"title": "New", "body": "", "labels": []}); v["board"]["8"] = json!("Todo"); });
    get(&f.st, &f.p, true).await.unwrap();
    let mut mine = old.cards.remove(0);
    (mine.id, mine.number) = ("PVTI_9".into(), Some(9));
    remember(&f.st, &f.p, &old, &mine).unwrap();
    assert_eq!((f.card(7).await.lane, f.card(8).await.lane, f.plan().await.cards.len()), (Some("done"), Some("planned"), 3));
}

#[tokio::test]
async fn a_card_that_github_refuses_can_be_dropped() {
    let f = fix(&FOUR);
    f.on().await;
    std::fs::write(f.path().join("fail-issue-create"), "issues are disabled").unwrap();
    let w = f.worker("Mend nets", None, "edit_in_worktree");
    f.is(&w, "working");
    add(&f.st, &f.p, NewCard { title: "Bees".into(), body: String::new(), category: None, tags: vec![], part: None, under: None }, "You", "").await.unwrap();
    f.pass().await;
    let waiting: Vec<String> = f.plan().await.cards.into_iter().filter(|c| c.kind == "waiting").map(|c| c.id).collect();
    assert_eq!(waiting.len(), 2);
    for id in &waiting {
        drop_waiting(&f.st, &f.p, id, "You").await.unwrap();
    }
    std::fs::remove_file(f.path().join("fail-issue-create")).unwrap();
    f.pass().await;
    assert_eq!((f.gh()["issues"].as_object().unwrap().len(), f.plan().await.cards.len()), (1, 1));
    let n = f.feature().await;
    let id: String = f.st.store.conn().query_row("SELECT id FROM plan_cards WHERE number=?1", [n], |r| r.get(0)).unwrap();
    assert!(drop_waiting(&f.st, &f.p, &id, "You").await.is_err(), "on the board");
}

#[tokio::test]
async fn a_worker_writes_only_design_docs_and_its_own() {
    let f = fix(&FOUR);
    let make = |source_kind, source_id| f.st.artifacts().create(crate::artifacts::NewArtifact { project_id: Some(&f.p), title: "Notes", kind: "md", lang: None, source_kind, source_id, chat_id: None, author_backend: Some("user"), author_label: "You" }, "mine").unwrap().id;
    let (theirs, own) = (make("user", None), make("thread", Some("t")));
    assert!(!docs::open_to(&f.st, &f.p, &theirs, "t").unwrap() && docs::open_to(&f.st, &f.p, &own, "t").unwrap());
    docs::write(&f.st, &f.p, docs::Write { id: Some(&theirs), title: None, text: None, note: None, cards: vec![], part: None, backend: "claude", by: "C", thread: None }).unwrap();
    assert!(docs::open_to(&f.st, &f.p, &theirs, "t").unwrap(), "a design doc now");
}

/// Council's own upkeep stops with the project. What a person does on the board still works.
#[tokio::test]
async fn a_paused_project_keeps_its_board_as_it_is() {
    let f = fix(&FOUR);
    f.on().await;
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    let other = f.worker("Mend nets", None, "edit_in_worktree");
    let part = f.worker("Hooks", None, "edit_in_worktree");
    f.st.store.conn().execute("INSERT INTO delivery_parts(thread_id,owner_id,output,reason,updated_at) VALUES(?1,?2,'Hooks','x',1)", [&part, &w]).unwrap();
    for id in [&w, &other, &part] { f.is(id, "working"); }
    let Fix { dir, st, p } = f;
    let f = Fix { dir, st: AppState::new(Paths::under(&std::env::temp_dir().join("unused")), Store::in_memory().unwrap(), Settings::default()), p };
    let st = Arc::new(st);
    let state = || f.gh();
    let before = state();
    let sink = st.sink();
    crate::projects::pause::pause(&st, &sink, &f.p, None).await.unwrap();
    // Also a pass that had begun when the pause came.
    sync::keep(&st, &f.p).await.unwrap();
    run(&st).await;
    assert_eq!(state(), before);
    let shown = get(&st, &f.p, false).await.unwrap();
    assert!(shown.problem.is_none(), "{:?}", shown.problem);
    let card = shown.cards.into_iter().find(|c| c.number == Some(n)).unwrap();
    move_to(&st, &f.p, &card.id, "testing", "You").await.unwrap();
    assert_eq!(state()["board"][n.to_string()], "Testing");

    // The coordinator's tools change nothing either, whichever way it tries. A person's own tag does.
    let before = state();
    let c = st.store.create_thread_kind(&f.p, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
    let g = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: f.p.clone(), thread_id: c.id };
    let tag_args = json!({"number": n, "tags": ["rain"]});
    let tries = [
        ("plan_feature", json!({"title": "Bees", "description": "Bees fly", "kind": "Art"})),
        ("tag_card", tag_args.clone()),
        ("board_set_status", json!({"number": n, "status": "Done"})),
        ("github_issue_create", json!({"title": "Bees"})),
        ("github_issue_update", json!({"number": n, "add_labels": ["rain"]})),
    ];
    for (tool, args) in &tries {
        let e = crate::mcp::tools::call(&st, &g, tool, args).await.unwrap_err().to_string();
        assert!(e.starts_with("This project is paused"), "{tool}: {e}");
    }
    // Also when the pause comes after the tool was let through.
    let bees = || NewCard { title: "Bees".into(), body: String::new(), category: None, tags: vec![], part: None, under: None };
    assert!(add(&st, &f.p, bees(), "Coordinator", "Planned by the coordinator").await.is_err());
    assert!(tag(&st, &f.p, |c| c.number == Some(n), None, &["rain".into()], Some(&[]), "Coordinator").await.is_err());
    assert_eq!(state(), before);
    assert!(!get(&st, &f.p, false).await.unwrap().cards.iter().any(|c| c.title == "Bees"), "nothing waits for the resume");
    tag(&st, &f.p, |c| c.number == Some(n), None, &["snow".into()], Some(&[]), "You").await.unwrap();
    assert!(state()["issues"][n.to_string()].to_string().contains("snow"));

    crate::projects::pause::resume(&st, &sink, &f.p).await.unwrap();
    sync::keep(&st, &f.p).await.unwrap();
    let after = state();
    let titles: Vec<_> = after["issues"].as_object().unwrap().values().map(|i| i["title"].as_str().unwrap().to_string()).collect();
    assert!(titles.contains(&"Mend nets".to_string()) && !titles.contains(&"Hooks".to_string()), "{titles:?}");
    crate::mcp::tools::call(&st, &g, "tag_card", &tag_args).await.unwrap();
    assert!(state()["issues"][n.to_string()].to_string().contains("rain"));
}

#[test]
fn times_go_back_to_what_github_writes() {
    for t in ["1970-01-01T00:00:00Z", "2024-02-29T12:30:05Z", "2026-12-31T23:59:59Z", "2027-01-01T00:00:00Z", "2027-03-01T08:05:00Z"] {
        assert_eq!(recent::iso(millis(t)), t);
    }
}

impl Fix {
    fn said(&self, thread: &str, kind: &str, text: &str, minutes_ago: i64) {
        self.st.store.conn().execute("INSERT INTO thread_items(id,thread_id,kind,text,created_at) VALUES(?1,?2,?3,?4,?5)",
            params![uuid::Uuid::new_v4().to_string(), thread, kind, text, now_ms() - minutes_ago * 60_000]).unwrap();
    }
    fn set(&self, thread: &str, column: &str, value: &str) {
        self.st.store.conn().execute(&format!("UPDATE threads SET {column}=?2 WHERE id=?1"), params![thread, value]).unwrap();
    }
}

#[tokio::test]
async fn recent_work_is_worked_on_completed_and_pushed() {
    let f = fix(&FOUR);
    f.on().await;
    let ago = |m: i64| recent::iso(now_ms() - m * 60_000);
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    f.set(&w, "branch", "claude/p-t1-fishing");
    f.set(&w, "pr_url", "https://github.com/X/H/pull/52");
    f.said(&w, "assistant", "An old word", 90);
    f.said(&w, "assistant", "\n## **The line** is in `Rod.cs`\nmore", 20);
    f.said(&w, "tool", "", 10);
    // Council's own notes and what the user wrote are no work.
    let quiet = f.worker("Quiet", Some(7), "edit_in_worktree");
    f.said(&quiet, "note", "Council noticed something", 5);
    f.said(&quiet, "user", "Hello?", 5);
    let alone = f.worker("Look around", None, "read_only");
    f.said(&alone, "assistant", "Nothing here", 3);
    f.change(|v| v["activity"] = json!([
        {"activity_type": "push", "ref": "refs/heads/claude/p-t1-fishing", "timestamp": ago(8)},
        {"activity_type": "branch_creation", "ref": "refs/heads/claude/p-t1-fishing", "timestamp": ago(30)},
        {"activity_type": "push", "ref": "refs/heads/claude/p-t1-fishing", "timestamp": ago(70)},
        {"activity_type": "push", "ref": "refs/heads/somebody-else", "timestamp": ago(2)},
        {"activity_type": "branch_deletion", "ref": "refs/heads/claude/p-t1-fishing", "timestamp": ago(1)},
    ]));
    let r = recent::get(&f.st, &f.p, 60).await.unwrap();
    assert_eq!((r.problem, r.items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>()), (None, vec!["Look around", "Fishing line"]));
    assert!(r.items[0].card.is_none() && r.items[0].pushed.is_none());
    let i = &r.items[1];
    let (worked, pushed) = (i.worked.as_ref().unwrap(), i.pushed.as_ref().unwrap());
    assert_eq!((i.number, worked.workers.as_slice(), worked.said.as_str()), (Some(n), &[1][..], "The line is in Rod.cs"));
    assert_eq!((pushed.times, pushed.merged, i.completed.is_none()), (2, None, true));
    assert_eq!(i.at, pushed.at);
    // A shorter time leaves out what is older.
    let r = recent::get(&f.st, &f.p, 9).await.unwrap();
    assert_eq!((r.items[1].worked.is_none(), r.items[1].pushed.as_ref().unwrap().times), (true, 1));

    // Merged: Council completes the card, and says why.
    f.change(|v| { v["pulls"]["52"] = json!("MERGED"); v["closed"] = json!([
        {"number": 52, "closed_at": ago(1), "pull_request": {"html_url": "https://github.com/x/h/pull/52", "merged_at": ago(1)}},
        {"number": n, "closed_at": ago(1), "state_reason": "completed"},
        {"number": 7, "closed_at": ago(1), "state_reason": "not_planned"},
    ]); });
    f.is(&w, "done");
    f.pass().await;
    let r = recent::get(&f.st, &f.p, 60).await.unwrap();
    let i = r.items.iter().find(|i| i.number == Some(n)).unwrap();
    assert_eq!((i.completed.as_ref().unwrap().why.as_str(), i.pushed.as_ref().unwrap().merged), ("Pull request 52 was merged", Some(52)));
    assert!(!r.items.iter().any(|i| i.number == Some(7)), "given up isn't completed");
    // Put back by a person: not completed any more.
    let card = f.card(n).await.id;
    move_to(&f.st, &f.p, &card, "progress", "You").await.unwrap();
    let r = recent::get(&f.st, &f.p, 60).await.unwrap();
    assert!(r.items.iter().find(|i| i.number == Some(n)).unwrap().completed.is_none());
}

#[tokio::test]
async fn recent_work_counts_a_review_for_what_it_reviews_and_does_without_github() {
    let f = fix(&FOUR);
    f.on().await;
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    let review = f.worker("Review Fishing", None, "read_only");
    f.st.store.conn().execute("INSERT INTO orchestration_tasks(id,body) VALUES(?1,?2)", params![review, json!({"review_of": w}).to_string()]).unwrap();
    f.said(&review, "assistant", "I found two things", 2);
    std::fs::write(f.path().join("fail-api"), "").unwrap();
    let r = recent::get(&f.st, &f.p, 60).await.unwrap();
    assert!(r.problem.unwrap().contains("pushes, merges and closed issues may be missing"));
    assert_eq!((r.items.len(), r.items[0].number, r.items[0].worked.as_ref().unwrap().said.as_str()), (1, Some(n), "I found two things"));
    f.said(&w, "assistant", "Fixed both", 4);
    let r = recent::get(&f.st, &f.p, 60).await.unwrap();
    let worked = r.items[0].worked.as_ref().unwrap();
    assert_eq!((worked.said.as_str(), worked.workers.as_slice()), ("Fixed both", &[1, 2][..]));
    // A review on this computer: its task names no worker, only its round does.
    let local = f.worker("Review Fishing again", None, "read_only");
    f.st.store.conn().execute("INSERT INTO orchestration_tasks(id,body) VALUES(?1,'{}')", [&local]).unwrap();
    f.st.store.conn().execute("INSERT INTO review_rounds VALUES(?1,?2,'abc','full',NULL,1)", params![local, w]).unwrap();
    f.said(&local, "assistant", "Both are fixed", 1);
    let r = recent::get(&f.st, &f.p, 60).await.unwrap();
    assert_eq!((r.items.len(), r.items[0].worked.as_ref().unwrap().workers.as_slice()), (1, &[1, 2, 3][..]));
}

#[tokio::test]
async fn recent_work_hears_a_web_worker_by_its_check_ins() {
    let f = fix(&FOUR);
    f.on().await;
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    f.st.store.conn().execute("UPDATE threads SET cloud=1 WHERE id=?1", [&w]).unwrap();
    crate::projects::autopilot::init(&f.st.store.conn()).unwrap();
    let report = |sha: &str, text: &str, ago: i64| {
        f.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,'report',?3,?4,1)",
            params![w, sha, json!({"turn": 1, "waiting": false, "text": text}).to_string(), now_ms() - ago * 60_000]).unwrap();
    };
    let started = |ago: i64| f.st.store.conn().execute("UPDATE threads SET started_at=?2 WHERE id=?1", params![w, now_ms() - ago * 60_000]).unwrap();
    started(2);
    assert!(recent::get(&f.st, &f.p, 60).await.unwrap().unfinished.is_empty(), "only just launched");
    started(95);
    report("a", "Started", 90);
    let r = recent::get(&f.st, &f.p, 60).await.unwrap();
    assert!(r.items.is_empty());
    let u = &r.unfinished[0];
    assert_eq!((r.unfinished.len(), u.number, u.worked.as_ref().unwrap().said.as_str()), (1, Some(n), "Started"), "quiet work that isn't finished still shows");
    assert!((now_ms() - u.at) / 60_000 >= 89);
    report("b", "Tuning the float", 5);
    let r = recent::get(&f.st, &f.p, 60).await.unwrap();
    let worked = r.items[0].worked.as_ref().unwrap();
    assert_eq!((r.items[0].number, worked.said.as_str(), worked.workers.len()), (Some(n), "Tuning the float", 1));
    assert!(r.unfinished.is_empty());
    f.st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at-3*86400000", []).unwrap();
    f.is(&w, "done");
    assert!(recent::get(&f.st, &f.p, 60).await.unwrap().unfinished.is_empty());
}

#[tokio::test]
async fn recent_work_keeps_completions_through_a_busy_day_and_leaves_old_ones_out() {
    let f = fix(&FOUR);
    f.on().await;
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    f.set(&w, "pr_url", "https://github.com/X/H/pull/52");
    f.change(|v| v["pulls"]["52"] = json!("MERGED"));
    f.is(&w, "done");
    f.pass().await;
    let completed = |r: recent::Recent| r.items.into_iter().find(|i| i.number == Some(n)).and_then(|i| i.completed);
    // More moves than the list shows, and more than are kept from before the last day.
    for _ in 0..LOG_KEPT + 20 { log(&f.st, &f.p, Some(7), "Other", "Planned → In progress", "", "Council").unwrap(); }
    let logged = completed(recent::get(&f.st, &f.p, 1440).await.unwrap()).expect("still there").at;
    // Merged half an hour before Council noticed.
    let merged = millis(&recent::iso(now_ms() - 30 * 60_000));
    f.change(|v| v["closed"] = json!([{"number": 52, "closed_at": recent::iso(merged), "pull_request": {"html_url": "https://github.com/X/H/pull/52", "merged_at": recent::iso(merged)}}]));
    let at = completed(recent::get(&f.st, &f.p, 60).await.unwrap()).unwrap().at;
    assert!(at == merged && at < logged);
    // Completed three days ago, and its issue closed only now.
    f.st.store.conn().execute("UPDATE plan_log SET at=at-3*86400000", []).unwrap();
    for _ in 0..3 { log(&f.st, &f.p, Some(7), "Other", "Planned → In progress", "", "Council").unwrap(); }
    f.change(|v| v["closed"] = json!([{"number": n, "closed_at": recent::iso(now_ms() - 60_000), "state_reason": "completed"}]));
    assert!(completed(recent::get(&f.st, &f.p, 60).await.unwrap()).is_none());
    let left: i64 = f.st.store.conn().query_row("SELECT count(*) FROM plan_log", [], |r| r.get(0)).unwrap();
    assert_eq!(left, LOG_KEPT + 1, "the old ones go, except the card's last move");
}

#[tokio::test]
async fn recent_work_reads_every_page_of_a_busy_repository() {
    let f = fix(&FOUR);
    f.on().await;
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    f.set(&w, "branch", "claude/p-t1-fishing");
    let push = |branch: &str, ago: i64| json!({"activity_type": "push", "ref": format!("refs/heads/{branch}"), "timestamp": recent::iso(now_ms() - ago * 60_000)});
    f.change(|v| v["activity"] = (0..250).map(|i| push(if i == 249 { "claude/p-t1-fishing" } else { "other" }, i)).collect());
    let r = recent::get(&f.st, &f.p, 1440).await.unwrap();
    assert_eq!((r.problem, r.items[0].pushed.as_ref().unwrap().times), (None, 1));
    let asked = f.calls("api---paginate");
    assert_eq!(asked, 1);
    assert!(recent::get(&f.st, &f.p, 60).await.unwrap().items.is_empty());
    assert_eq!(f.calls("api---paginate"), asked, "the first page reaches back far enough");
}

impl Fix {
    async fn piece(&self, title: &str, under: i64) -> i64 {
        add(&self.st, &self.p, NewCard { title: title.into(), body: String::new(), category: None, tags: vec![], part: None, under: Some(under) }, "Coordinator", "Planned").await.unwrap().unwrap()
    }
    /// A worker whose pull request stands like that.
    async fn built(&self, card: i64, pr: i64, state: &str) -> String {
        let w = self.worker("W", Some(card), "edit_in_worktree");
        self.st.store.conn().execute("UPDATE threads SET pr_url=?2 WHERE id=?1", params![w, format!("https://github.com/X/H/pull/{pr}")]).unwrap();
        self.change(|v| v["pulls"][pr.to_string()] = json!(state));
        self.is(&w, "done");
        w
    }
}

#[tokio::test]
async fn a_request_is_completed_only_when_every_card_in_it_is() {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    let (a, b) = (f.piece("Nets", whole).await, f.piece("Boats", whole).await);
    let gh = f.gh();
    assert_eq!((&gh["issues"][a.to_string()]["parent"], &gh["issues"][b.to_string()]["parent"]), (&json!(whole), &json!(whole)), "sub-issues on GitHub");
    assert_eq!(f.card(a).await.under, Some(whole));
    assert!(start_message(&f.st, &f.p, whole).unwrap().contains(&format!("#{a}, #{b}")));
    assert!(start_message(&f.st, &f.p, a).unwrap().contains(&format!("under: {a}")));
    assert!(holds_open(&f.st, &f.p, whole).unwrap() && !holds_open(&f.st, &f.p, a).unwrap());

    f.built(a, 51, "MERGED").await;
    // A worker on the whole itself was merged too. That doesn't complete it.
    f.built(whole, 53, "MERGED").await;
    f.pass().await;
    let c = f.card(whole).await;
    assert_eq!((f.card(a).await.lane, c.lane, c.reason.as_str()), (Some("done"), Some("progress"), "1 of 2 cards in it is completed"));
    assert_eq!((f.gh()["issues"][a.to_string()]["state"].as_str(), f.gh()["issues"][whole.to_string()]["state"].as_str()), (Some("CLOSED"), None));

    f.built(b, 52, "OPEN").await;
    f.pass().await;
    assert_eq!(f.card(whole).await.lane, Some("testing"));
    f.change(|v| v["pulls"]["52"] = json!("MERGED"));
    f.pass().await;
    let c = f.card(whole).await;
    assert_eq!((c.lane, c.reason.as_str(), c.open), (Some("done"), "All 2 cards in it are completed", false));
    assert_eq!((f.gh()["board"][whole.to_string()].as_str(), f.gh()["issues"][whole.to_string()]["state"].as_str()), (Some("Done"), Some("CLOSED")));
    let closed = f.calls("issue-close");
    f.pass().await;
    assert_eq!((closed, f.calls("issue-close"), f.calls("issue-reopen")), (3, 3, 0), "once each");
    assert!(!holds_open(&f.st, &f.p, whole).unwrap());

    // More is asked for: it goes on, and its issue is open again.
    let more = f.piece("Oars", whole).await;
    f.pass().await;
    assert_eq!((f.card(whole).await.lane, f.gh()["issues"][whole.to_string()]["state"].as_str()), (Some("progress"), Some("OPEN")));
    // Given up on GitHub: the rest still completes it.
    f.change(|v| v["issues"][more.to_string()]["state"] = json!("CLOSED"));
    f.pass().await;
    f.st.store.conn().execute("UPDATE board_cache SET fetched_at=0", []).unwrap();
    f.pass().await;
    assert_eq!(f.card(whole).await.lane, Some("done"));
}

#[tokio::test]
async fn a_card_that_isnt_linked_yet_still_holds_its_whole() {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    let a = f.piece("Nets", whole).await;
    std::fs::write(f.path().join("fail-api"), "").unwrap();
    let b = f.piece("Boats", whole).await;
    assert_eq!((f.card(b).await.under, f.gh()["issues"][b.to_string()]["parent"].clone()), (Some(whole), Value::Null));
    f.built(a, 51, "MERGED").await;
    f.pass().await;
    assert_eq!(f.card(whole).await.lane, Some("progress"));
    std::fs::remove_file(f.path().join("fail-api")).unwrap();
    f.pass().await;
    assert_eq!((f.card(b).await.waiting, f.gh()["issues"][b.to_string()]["parent"].clone()), (None, json!(whole)));
    // Moved into another card, and out again.
    nest(&f.st, &f.p, b, Some(7), "Coordinator").await.unwrap();
    assert_eq!((f.card(b).await.under, f.gh()["issues"][b.to_string()]["parent"].clone()), (Some(7), json!(7)));
    nest(&f.st, &f.p, b, None, "Coordinator").await.unwrap();
    assert_eq!((f.card(b).await.under, f.gh()["issues"][b.to_string()].get("parent").cloned()), (None, None));
    assert!(nest(&f.st, &f.p, b, Some(b), "Coordinator").await.is_err() && nest(&f.st, &f.p, b, Some(99), "Coordinator").await.is_err());
}

#[tokio::test]
async fn cards_that_council_never_touched_stay_as_they_are() {
    let f = fix(&FOUR);
    f.change(|v| {
        v["issues"]["8"] = json!({"title": "Old piece", "body": "", "labels": [], "parent": 7});
        v["board"]["8"] = json!("Done");
    });
    f.on().await;
    f.pass().await;
    assert_eq!((f.calls("project-item-edit"), f.calls("issue-close"), f.card(7).await.lane), (0, 0, Some("planned")));
}

#[tokio::test]
async fn an_issue_that_somebody_else_wrote_isnt_closed() {
    let f = fix(&FOUR);
    f.on().await;
    f.built(7, 51, "MERGED").await;
    f.pass().await;
    assert_eq!((f.card(7).await.lane, f.calls("issue-close")), (Some("done"), 0));
}

#[tokio::test]
async fn pull_requests_from_outside_come_onto_the_board() {
    let f = fix(&FOUR);
    let pr = |number: i64, state: &str, more: Value| { let mut v = json!({"number": number, "state": state}); v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone()); v };
    let before = recent::iso(now_ms() - 3_600_000);
    // Merged before Council looked for the first time.
    f.change(|v| v["prs"] = json!([pr(60, "MERGED", json!({"mergedAt": before}))]));
    f.on().await;
    // GitHub's times are whole seconds. Taken after the switch, a second on is later than it at any moment.
    let now = recent::iso(now_ms() + 1000);
    let n = f.feature().await;
    let w = f.worker("Nets", Some(n), "edit_in_worktree");
    f.st.store.conn().execute("UPDATE threads SET branch='mine' WHERE id=?1", [&w]).unwrap();
    f.is(&w, "queued");
    f.pass().await;
    f.change(|v| v["prs"] = json!([pr(60, "MERGED", json!({"mergedAt": before})), pr(61, "OPEN", json!({})), pr(62, "OPEN", json!({"body": "Closes #7."})),
        pr(63, "OPEN", json!({"headRefName": "mine"})), pr(64, "OPEN", json!({"author": {"is_bot": true}})), pr(65, "MERGED", json!({"mergedAt": now, "body": "Fixes #999"}))]));
    f.pass().await;
    let gh = f.gh();
    assert_eq!(gh["board"], json!({"7": "Testing", "41": "Todo", "61": "Testing", "65": "Done"}));
    assert_eq!((f.card(7).await.pulls, f.card(61).await.kind), (vec!["https://github.com/X/H/pull/62".to_string()], "pull_request".to_string()));
    f.change(|v| { v["prs"] = json!([pr(61, "MERGED", json!({"mergedAt": now})), pr(62, "MERGED", json!({"mergedAt": now, "body": "Closes #7."}))]); });
    f.pass().await;
    assert_eq!((f.gh()["board"]["61"].as_str(), f.card(7).await.lane, f.calls("issue-close")), (Some("Done"), Some("done"), 0));
    f.change(|v| v["closed"] = json!([{"number": 61, "closed_at": now, "pull_request": {"html_url": "https://github.com/X/H/pull/61", "merged_at": now}}]));
    assert!(recent::get(&f.st, &f.p, 60).await.unwrap().items.iter().any(|i| i.number == Some(61) && i.pushed.as_ref().is_some_and(|p| p.merged == Some(61))));
}

#[tokio::test]
async fn a_part_of_a_card_doesnt_complete_it_and_a_closed_one_neither() {
    let f = fix(&FOUR);
    f.on().await;
    f.change(|v| { v["prs"] = json!([{"number": 61, "state": "OPEN", "isDraft": true}, {"number": 62, "state": "OPEN", "body": "Part of #7"}]); });
    f.pass().await;
    assert_eq!((f.gh()["board"]["61"].as_str(), f.card(7).await.lane), (Some("In Progress"), Some("testing")));
    // Neither is in a list any more, so each is asked for.
    f.change(|v| { v["prs"] = json!([]); v["pulls"] = json!({"61": "CLOSED", "62": "MERGED"}); });
    f.pass().await;
    assert_eq!((f.card(61).await.reason.as_str(), f.card(7).await.lane, f.card(7).await.reason.as_str()), ("Pull request 61 was closed without being merged", Some("progress"), "Pull request 62, a part of it, was merged"));
}

// ---- a card is never completed, nor its issue closed, while a card in it isn't ----

/// A piece has two workers. The first one's pull request closed its issue on GitHub, the second still works.
async fn piece_half_done(column: Option<&str>) {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    let (a, b) = (f.piece("Nets", whole).await, f.piece("Boats", whole).await);
    f.built(b, 52, "MERGED").await;
    let w = f.worker("Second", Some(a), "edit_in_worktree");
    f.is(&w, "working");
    f.built(a, 51, "OPEN").await;
    f.pass().await;
    assert_eq!((f.card(a).await.lane, f.card(whole).await.lane), (Some("progress"), Some("progress")));
    f.change(|v| { v["pulls"]["51"] = json!("MERGED"); v["issues"][a.to_string()]["state"] = json!("CLOSED"); if let Some(c) = column { v["board"][a.to_string()] = json!(c); } });
    for _ in 0..3 { f.pass().await; }
    assert_ne!(f.card(whole).await.lane, Some("done"));
    // Its issue is open again, and it is completed with the second worker's work.
    assert_eq!((f.gh()["issues"][a.to_string()]["state"].as_str(), f.card(a).await.lane), (Some("OPEN"), Some("progress")));
}
#[tokio::test]
async fn a_piece_with_two_workers_waits_for_both() { piece_half_done(None).await }
#[tokio::test]
async fn a_piece_moved_to_the_last_column_waits_for_both() { piece_half_done(Some("Done")).await }

/// The whole's own pull request says "Closes" and was opened before the split. GitHub closes the issue at the merge.
async fn closed_by_github(column: Option<&str>, outside: bool) {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    if outside { f.change(|v| v["prs"] = json!([{"number": 51, "state": "OPEN", "body": format!("Closes #{whole}")}])); } else { f.built(whole, 51, "OPEN").await; }
    f.pass().await;
    f.piece("Nets", whole).await;
    f.pass().await;
    f.change(|v| { v["prs"] = json!([]); v["pulls"]["51"] = json!("MERGED"); v["issues"][whole.to_string()]["state"] = json!("CLOSED"); if let Some(c) = column { v["board"][whole.to_string()] = json!(c); } });
    for _ in 0..3 { f.pass().await; }
    let c = f.card(whole).await;
    assert!(c.lane != Some("done") && c.open);
}
#[tokio::test]
async fn a_merge_that_closes_the_whole_is_undone() { closed_by_github(None, false).await }
#[tokio::test]
async fn a_merge_that_completes_the_whole_is_undone() { closed_by_github(Some("Done"), false).await }
#[tokio::test]
async fn a_merge_from_elsewhere_that_closes_the_whole_is_undone() { closed_by_github(None, true).await }

/// Sub-issues made on GitHub since Council last read the board. `pass` always reads it again, so this one doesn't use it.
#[tokio::test]
async fn a_new_sub_issue_holds_the_whole() {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    f.built(whole, 51, "OPEN").await;
    f.pass().await;
    f.change(|v| { v["issues"]["8"] = json!({"title": "Made on GitHub", "body": "", "labels": [], "parent": whole}); v["board"]["8"] = json!("Todo"); v["pulls"]["51"] = json!("MERGED"); });
    f.st.store.conn().execute_batch("UPDATE plan_pulls SET checked_at=0; UPDATE board_cache SET fetched_at=fetched_at-120000").unwrap();
    sync::keep(&f.st, &f.p).await.unwrap();
    let (lane, issue) = (f.card(whole).await.lane, f.gh()["issues"][whole.to_string()]["state"].clone());
    f.pass().await;
    assert_ne!(lane, Some("done"));
    assert_ne!(issue, json!("CLOSED"));
}

/// The project gets another board. The cards go there, and the links between them are still on GitHub.
#[tokio::test]
async fn another_board_keeps_the_cards_in_a_card() {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    f.piece("Nets", whole).await;
    f.built(whole, 51, "MERGED").await;
    f.pass().await;
    assert_eq!(f.card(whole).await.lane, Some("progress"));
    f.st.store.conn().execute("UPDATE projects SET board='X/2' WHERE id=?1", [&f.p]).unwrap();
    f.change(|v| v["board"] = json!({}));
    f.pass().await;
    let (lane, issue) = (f.card(whole).await.lane, f.gh()["issues"][whole.to_string()]["state"].clone());
    // The heartbeats of the next minutes, before the board is read again.
    for _ in 0..3 { f.st.store.conn().execute("UPDATE plan_projects SET retry_at=0", []).unwrap(); sync::keep(&f.st, &f.p).await.unwrap(); }
    f.pass().await;
    assert_ne!(lane, Some("done"));
    assert_ne!(issue, json!("CLOSED"));
}

/// The worker that puts the pieces together is on the whole, and hasn't started yet.
#[tokio::test]
async fn a_whole_waits_for_its_own_last_worker() {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    let a = f.piece("Nets", whole).await;
    let w = f.worker("Put it together", Some(whole), "edit_in_worktree");
    f.is(&w, "queued");
    f.built(a, 51, "MERGED").await;
    f.pass().await;
    let c = f.card(whole).await;
    assert_ne!(c.lane, Some("done"));
}

/// An upgrade that stopped halfway.
#[test]
fn an_interrupted_upgrade_goes_on() {
    for drop in [vec!["plan_cards.pull"], vec!["plan_cards.closed", "plan_projects.outside_at"], vec!["plan_cards.under", "plan_cards.closed", "plan_cards.pull", "plan_projects.outside_at"]] {
        let s = Store::in_memory().unwrap();
        let c = s.conn();
        c.execute_batch("DROP TABLE plan_outside").unwrap();
        for d in &drop { let (t, k) = d.split_once('.').unwrap(); c.execute_batch(&format!("ALTER TABLE {t} DROP COLUMN {k}")).unwrap(); }
        for _ in 0..2 { crate::store::schema::migrate(&c).unwrap(); }
        c.query_row("SELECT count(under)+count(closed)+count(pull) FROM plan_cards", [], |r| r.get::<_, i64>(0)).unwrap();
        c.query_row("SELECT count(outside_at) FROM plan_projects", [], |r| r.get::<_, i64>(0)).unwrap();
        c.query_row("SELECT count(whole) FROM plan_outside", [], |r| r.get::<_, i64>(0)).unwrap();
    }
}

/// GitHub closes an issue: for a person (null), a board or a pull request. Its own automation may move the card too.
fn shut(f: &Fix, n: i64, closer: Value, column: Option<&str>) {
    f.change(|v| { v["issues"][n.to_string()]["state"] = json!("CLOSED"); v["issues"][n.to_string()]["closer"] = closer; if let Some(c) = column { v["board"][n.to_string()] = json!(c); } });
}

#[tokio::test]
async fn a_whole_with_a_card_made_on_github_goes_back() {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    f.change(|v| { v["issues"]["8"] = json!({"title": "By hand", "body": "", "labels": [], "parent": whole}); v["board"]["8"] = json!("Todo"); });
    f.built(whole, 51, "OPEN").await;
    f.pass().await;
    f.change(|v| v["pulls"]["51"] = json!("MERGED"));
    shut(&f, whole, json!("PullRequest"), Some("Done"));
    for _ in 0..4 {
        f.pass().await;
        assert_ne!(f.card(whole).await.lane, Some("done"));
    }
    assert!(f.card(whole).await.open && f.calls("issue-reopen") == 1);
}

#[tokio::test]
async fn a_merge_that_closes_the_middle_card_leaves_the_top_one() {
    let f = fix(&FOUR);
    f.on().await;
    let top = f.feature().await;
    let mid = f.piece("Mid", top).await;
    f.built(mid, 51, "OPEN").await;
    f.pass().await;
    f.piece("Low", mid).await;
    f.pass().await;
    f.change(|v| v["pulls"]["51"] = json!("MERGED"));
    shut(&f, mid, json!("PullRequest"), Some("Done"));
    for _ in 0..3 {
        f.pass().await;
        for n in [mid, top] { let c = f.card(n).await; assert!(c.lane != Some("done") && c.open, "{n}"); }
    }
}

/// GitHub's own automation is a moment behind: Council reads the board after the closing and before the move.
#[tokio::test]
async fn a_late_move_by_github_is_undone_once() {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    f.piece("Nets", whole).await;
    f.built(whole, 51, "OPEN").await;
    f.pass().await;
    f.change(|v| v["pulls"]["51"] = json!("MERGED"));
    shut(&f, whole, json!("PullRequest"), None);
    f.pass().await;
    f.change(|v| v["board"][whole.to_string()] = json!("Done"));
    // The very next pass reads the board, however new the last answer is.
    sync::keep(&f.st, &f.p).await.unwrap();
    assert_eq!(f.card(whole).await.lane, Some("progress"));
    // A second merge closes it again, and that is undone too.
    shut(&f, whole, json!("Commit"), None);
    f.pass().await;
    f.pass().await;
    assert_eq!((f.card(whole).await.open, f.calls("issue-reopen")), (true, 2));
    // Later moves on GitHub are a person's.
    f.pass().await;
    f.change(|v| v["board"][whole.to_string()] = json!("Done"));
    f.pass().await;
    assert_eq!(f.card(whole).await.lane, Some("done"));
}

#[tokio::test]
async fn an_issue_that_a_person_or_a_board_closed_isnt_opened() {
    for column in [None, Some("Done")] {
        for closer in [Value::Null, json!("ProjectV2")] {
            let f = fix(&FOUR);
            f.on().await;
            let whole = f.feature().await;
            let a = f.piece("Nets", whole).await;
            let w = f.worker("Nets", Some(a), "edit_in_worktree");
            f.is(&w, "working");
            f.pass().await;
            for n in [whole, a] { shut(&f, n, closer.clone(), column); }
            for _ in 0..3 { f.pass().await; }
            assert_eq!(f.calls("issue-reopen"), 0);
            // The person opens it, and a merge closes it later.
            f.change(|v| v["issues"][whole.to_string()]["state"] = json!("OPEN"));
            f.pass().await;
            shut(&f, whole, json!("PullRequest"), None);
            f.pass().await;
            assert_eq!((f.card(whole).await.open, f.calls("issue-reopen")), (true, 1));
        }
    }
}

#[tokio::test]
async fn a_closed_card_that_council_never_moved_stays_so() {
    let f = fix(&FOUR);
    f.change(|v| { v["issues"]["8"] = json!({"title": "Old piece", "body": "", "labels": [], "parent": 7}); v["board"]["8"] = json!("Todo"); });
    f.on().await;
    f.pass().await;
    row_of(&f.st, &place(&f.st, &f.p).unwrap(), 7, "Old idea").unwrap();
    shut(&f, 7, json!("PullRequest"), Some("Done"));
    for _ in 0..3 { f.pass().await; }
    assert_eq!((f.calls("issue-reopen"), f.calls("issue-close"), f.calls("project-item-edit")), (0, 0, 0));
}

#[tokio::test]
async fn what_a_person_closed_or_completed_stays_so() {
    let f = fix(&FOUR);
    f.on().await;
    let whole = f.feature().await;
    let (a, b) = (f.piece("Nets", whole).await, f.piece("Boats", whole).await);
    let w = f.worker("Boats", Some(b), "edit_in_worktree");
    f.is(&w, "working");
    f.pass().await;
    // The whole was called off on GitHub, while work goes on.
    shut(&f, whole, Value::Null, None);
    for _ in 0..3 { f.pass().await; }
    assert_eq!((f.calls("issue-reopen"), f.gh()["issues"][whole.to_string()]["state"].as_str()), (0, Some("CLOSED")));
    f.change(|v| v["issues"][whole.to_string()]["state"] = json!("OPEN"));
    // One piece is completed by hand, though its worker goes on. The other is given up on GitHub after its worker failed.
    let id = f.card(b).await.id;
    move_to(&f.st, &f.p, &id, "done", "You").await.unwrap();
    f.pass().await;
    assert_eq!(f.card(whole).await.lane, Some("progress"));
    let failed = f.worker("Nets", Some(a), "edit_in_worktree");
    f.is(&failed, "failed");
    f.change(|v| v["issues"][a.to_string()]["state"] = json!("CLOSED"));
    f.pass().await;
    f.pass().await;
    assert_eq!(f.card(whole).await.lane, Some("done"));
}

#[tokio::test]
async fn a_summary_reads_what_happened_and_runs_a_small_model() {
    use crate::backends::turn::tests::fake_cli;
    let f = fix(&FOUR);
    f.on().await;
    let n = f.feature().await;
    let w = f.worker("Fishing", Some(n), "edit_in_worktree");
    f.is(&w, "working");
    f.pass().await;
    f.said(&w, "assistant", "An old word", 90);
    f.said(&w, "assistant", "The first try didn't work", 30);
    f.said(&w, "assistant", &format!("The line breaks now. {}", "z".repeat(9_000)), 20);
    f.said(&w, "tool", "secret tool output", 10);
    // Merged, while the card stays where it is: the board may be moved by hand only.
    f.set(&w, "pr_url", "https://github.com/X/H/pull/52");
    f.change(|v| v["closed"] = json!([{"number": 52, "closed_at": recent::iso(now_ms()), "pull_request": {"html_url": "https://github.com/X/H/pull/52", "merged_at": recent::iso(now_ms() - 60_000)}}]));
    let Fix { dir, st, p } = f;
    let sample = format!("{}/../docs/samples/claude-chat.jsonl", env!("CARGO_MANIFEST_DIR"));
    let seen = dir.path().join("seen");
    let claude = fake_cli(dir.path(), "claude", &format!("printf '%s\\n' \"$@\" > '{0}.args'; cat > '{0}'; cat '{sample}'", seen.display()));
    st.settings.write().unwrap().claude_path = claude.display().to_string();
    let name = st.store.accounts().unwrap()[0].name.clone();
    let st = Arc::new(st);
    let s = summary::get(&st, &p, 60).await.unwrap();
    assert_eq!((s.account.as_str(), s.cards, s.left_out, s.problem), (name.as_str(), 1, 0, None));
    assert!(!s.text.is_empty());
    let (args, read) = (std::fs::read_to_string(dir.path().join("seen.args")).unwrap(), std::fs::read_to_string(&seen).unwrap());
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[args.iter().position(|a| *a == "--model").unwrap() + 1], "haiku");
    assert!(!args.contains(&"--effort"));
    let at = |t: &str| read.find(t).unwrap_or_else(|| panic!("{t:?} isn't in: {read}"));
    assert!(at("State now: In progress") < at("Its changes were merged in this time\n") && at("Its changes were merged in this time\n") < at("The line breaks now.") && at("The line breaks now.") < at("The first try didn't work"));
    assert!(read.contains(&format!("#{n} Fishing line")) && !read.contains("An old word") && !read.contains("secret tool output"));
    assert!(read.matches('z').count() < 2_000, "long messages are cut");
    // Nothing happened, so no model is started.
    std::fs::remove_file(&seen).unwrap();
    assert!({ st.store.conn().execute("DELETE FROM thread_items", []).unwrap(); std::fs::write(dir.path().join("fail-api"), "").unwrap(); summary::get(&st, &p, 5).await }.unwrap_err().to_string().contains("Nothing happened"));
    assert!(!seen.exists());
}

/// A stand-in for Claude that keeps what it was asked, and the notes in it.
async fn notes(f: Fix, minutes: i64) -> (summary::Summary, String) {
    let sample = format!("{}/../docs/samples/claude-chat.jsonl", env!("CARGO_MANIFEST_DIR"));
    let seen = f.path().join("seen");
    let claude = crate::backends::turn::tests::fake_cli(f.path(), "claude", &format!("cat > '{}'; cat '{sample}'", seen.display()));
    f.st.settings.write().unwrap().claude_path = claude.display().to_string();
    let Fix { dir: _dir, st, p } = f;
    let s = summary::get(&Arc::new(st), &p, minutes).await.unwrap();
    let all = std::fs::read_to_string(seen).unwrap();
    (s, all[all.find("<notes>\n").unwrap() + 8..all.find("\n</notes>").unwrap()].to_string())
}

#[tokio::test]
async fn a_summary_hears_every_open_question_and_approval() {
    // The board may be moved by hand, and the turn that asked may have ended.
    for (auto, status) in [(true, "waiting_for_you"), (false, "waiting_for_you"), (true, "idle")] {
        let f = fix(&FOUR);
        f.on().await;
        let n = f.feature().await;
        if !auto { set(&f.st, &f.p, false, Columns::new()).await.unwrap(); }
        let w = f.worker("Fishing", Some(n), "edit_in_worktree");
        f.said(&w, "assistant", "The rod is drawn", 20);
        // It did nothing in this time, but it still waits.
        let old = f.worker("Herons", None, "edit_in_worktree");
        let boss = f.st.store.create_thread_kind(&f.p, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap().id;
        let ask = |t: &str, q: &str| f.st.store.add_decision(&f.p, t, "x", q, &["Yes".into(), "No".into()], None).unwrap();
        ask(&w, "Should the line\nbreak?");
        ask(&old, "Do herons fly off?");
        ask(&boss, "Which comes first?");
        let answered = ask(&w, "Is it answered?");
        f.st.store.answer_decision(&answered.id, "Yes").unwrap();
        f.st.store.add_item(&old, "approval", "Bash", "curl -H 'token: hush'", None, Some("open"), Some("r")).unwrap();
        f.is(&w, status);
        f.pass().await;
        let (_, read) = notes(f, 60).await;
        let (waits, work) = read.split_once("## The work").unwrap();
        for line in [format!("- #{n} Fishing line asks: Should the line break?"), "Herons asks: Do herons fly off?".into(), "- The coordinator asks: Which comes first?".into(), "Herons asks for permission to use Bash".into()] {
            assert!(waits.contains(&line), "{line:?} isn't in: {read}");
        }
        assert!(work.contains("The rod is drawn") && !read.contains("hush") && !read.contains("Is it answered?"), "{read}");
    }
}

#[tokio::test]
async fn a_summary_keeps_to_its_size() {
    let f = fix(&FOUR);
    f.on().await;
    for i in 0..160 {
        let w = f.worker(&format!("{i} {}", "t".repeat(110)), None, "edit_in_worktree");
        for m in 1..5 { f.said(&w, "assistant", &"w".repeat(3000), m); }
        f.st.store.add_decision(&f.p, &w, "x", &"q".repeat(900), &["Yes".into(), "No".into()], None).unwrap();
    }
    let (s, read) = notes(f, 60).await;
    let size = read.chars().count();
    assert!(size <= 60_100 && size > 50_000, "{size}");
    assert!(read.contains(" more\n") && s.cards + s.left_out == 160 && s.left_out > 0, "{} {}", s.cards, s.left_out);
}

#[tokio::test]
async fn the_pull_request_of_an_archived_worker_still_counts() {
    for on_whole in [false, true] {
        for end in ["MERGED", "CLOSED"] {
            let f = fix(&FOUR);
            f.on().await;
            let whole = f.feature().await;
            let (a, b) = (f.piece("Nets", whole).await, f.piece("Boats", whole).await);
            f.built(a, 51, "MERGED").await;
            let on = if on_whole { f.built(b, 53, "MERGED").await; whole } else { b };
            let w = f.built(on, 52, "OPEN").await;
            tidy(&f, &w);
            for _ in 0..2 { f.pass().await; }
            let (c, o) = (f.card(whole).await, f.card(on).await);
            assert!(c.lane != Some("done") && c.open && f.gh()["issues"][whole.to_string()]["state"] != "CLOSED");
            assert_eq!((o.lane, o.reason.as_str()), (Some("testing"), "Pull request 52 isn't merged yet"));
            assert!(o.workers.iter().all(|x| x.id != w), "it is put away");
            f.change(|v| v["pulls"]["52"] = json!(end));
            for _ in 0..2 { f.pass().await; }
            // Given up, it no longer holds its card. A piece that nothing else was made for isn't completed by that.
            let done = on_whole || end == "MERGED";
            assert_eq!(f.card(whole).await.lane == Some("done"), done, "{on_whole} {end}");
        }
    }
}

#[tokio::test]
async fn the_mark_of_a_reopening_lasts_one_pass() {
    for gone in [false, true] {
        let f = fix(&FOUR);
        f.on().await;
        let n = f.feature().await;
        f.built(n, 51, "OPEN").await;
        f.built(n, 52, "OPEN").await;
        f.pass().await;
        f.change(|v| v["pulls"]["51"] = json!("MERGED"));
        shut(&f, n, json!("PullRequest"), Some("Done"));
        f.pass().await;
        let mark = || f.st.store.conn().query_row("SELECT closed FROM plan_cards WHERE number=?1", [n], |r| r.get::<_, Option<i64>>(0)).unwrap();
        assert_eq!((mark(), f.calls("issue-reopen")), (Some(3), 1));
        if gone {
            f.change(|v| { v["board"].as_object_mut().unwrap().remove(&n.to_string()); });
        } else {
            f.change(|v| v["pulls"]["52"] = json!("MERGED"));
            shut(&f, n, json!("PullRequest"), Some("Done"));
        }
        for _ in 0..2 { f.pass().await; }
        assert_ne!(mark(), Some(3));
        let before = f.calls("api-graphql");
        for _ in 0..5 { sync::keep(&f.st, &f.p).await.unwrap(); }
        assert_eq!(f.calls("api-graphql"), before, "the board isn't read again in every pass");
        if !gone {
            assert_eq!((f.card(n).await.lane, mark(), f.calls("issue-reopen")), (Some("done"), Some(1), 1));
        }
    }
}

#[tokio::test]
async fn an_old_error_goes_when_the_retry_works() {
    for call in ["fail-project-item-edit", "fail-issue-reopen"] {
        let f = fix(&FOUR);
        f.on().await;
        let whole = f.feature().await;
        f.piece("Nets", whole).await;
        f.built(whole, 51, "OPEN").await;
        f.pass().await;
        f.change(|v| v["pulls"]["51"] = json!("MERGED"));
        shut(&f, whole, json!("PullRequest"), Some("Done"));
        std::fs::write(f.path().join(call), "").unwrap();
        for _ in 0..2 { f.pass().await; }
        assert!(f.card(whole).await.waiting.is_some(), "{call}");
        std::fs::remove_file(f.path().join(call)).unwrap();
        for _ in 0..2 { f.pass().await; }
        let c = f.card(whole).await;
        assert!(c.lane != Some("done") && c.open && c.waiting.is_none(), "{call}: {:?}", c.waiting);
    }
}

fn tidy(f: &Fix, w: &str) {
    let o = crate::orchestration::archive::archive(&f.st.store.conn(), &f.p, &[w.to_string()], "tidy", 1).unwrap();
    assert_eq!(o.archived.len(), 1);
}

#[tokio::test]
async fn putting_a_replaced_worker_away_doesnt_open_its_completed_card() {
    for status in ["failed", "stopped"] {
        let f = fix(&FOUR);
        f.on().await;
        let n = f.feature().await;
        let t1 = f.built(n, 51, "OPEN").await;
        f.is(&t1, status);
        f.built(n, 52, "MERGED").await;
        for _ in 0..2 { f.pass().await; }
        assert_eq!(f.card(n).await.lane, Some("done"));
        tidy(&f, &t1);
        for _ in 0..3 { f.pass().await; }
        assert_eq!((f.card(n).await.lane, f.calls("issue-reopen")), (Some("done"), 0), "{status}");
    }
}

#[tokio::test]
async fn a_failed_worker_put_away_alone_still_holds() {
    for on_whole in [false, true] {
        let f = fix(&FOUR);
        f.on().await;
        let whole = f.feature().await;
        let (a, b) = (f.piece("Nets", whole).await, f.piece("Boats", whole).await);
        f.built(a, 51, "MERGED").await;
        if on_whole { f.built(b, 53, "MERGED").await; }
        let w = f.built(if on_whole { whole } else { b }, 52, "OPEN").await;
        f.is(&w, "failed");
        tidy(&f, &w);
        for _ in 0..3 { f.pass().await; }
        assert_ne!(f.card(whole).await.lane, Some("done"), "{on_whole}");
        f.change(|v| v["pulls"]["52"] = json!("MERGED"));
        for _ in 0..3 { f.pass().await; }
        assert_eq!(f.card(whole).await.lane, Some("done"), "{on_whole}");
    }
}
