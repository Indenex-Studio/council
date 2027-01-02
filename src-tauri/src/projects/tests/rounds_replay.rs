//! What a real model does on the real page. Not part of the tests: it runs only with COUNCIL_REPLAY set to a
//! new folder, and then waits there for the model's tool calls (see docs/keeping-work-moving.md).
//!
//! It rebuilds the shape of a night on which two steps had waited for days although both could have started, and a
//! worker's fresh session was refused. The project, its plan and its messages are made up. Council is real here,
//! Claude, Codex and GitHub aren't.
use super::*;
use std::{fs, path::Path};

const M: i64 = MINUTE;

impl World {
    fn worker(&self, number: i64, title: &str, issue: Option<i64>, status: &str, started: i64, updated: i64) -> Thread {
        let t = self.st.store.create_thread(&self.p.id, title, title, "claude", self.web.account_id.as_deref().unwrap(), None, "edit_in_worktree", "coordinator").unwrap();
        let now = now_ms();
        self.st.store.conn().execute("UPDATE threads SET number=?2, issue=?3, status=?4, started_at=?5, updated_at=?6, cloud=1, session_id='x' WHERE id=?1",
            params![t.id, number, issue, status, now - started, now - updated]).unwrap();
        self.st.store.thread(&t.id).unwrap()
    }
    fn says(&self, kind: &str, ago: i64, text: &str) {
        let it = self.st.store.add_item(&self.seat.id, kind, "", text, None, None, None).unwrap();
        self.st.store.conn().execute("UPDATE thread_items SET created_at=?2 WHERE id=?1", params![it.id, now_ms() - ago]).unwrap();
    }
    fn report(&self, t: &Thread, ago: i64, text: &str) {
        let at = now_ms() - ago;
        self.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed,detail) VALUES(?1,?2,'report',?3,1,?4)",
            params![t.id, format!("{at:040}"), at, json!({"turn": 0, "text": text, "waiting": false}).to_string()]).unwrap();
        self.st.store.conn().execute("INSERT OR REPLACE INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,'','read',?2,1)", params![t.id, now_ms()]).unwrap();
    }
    fn refused(&self, t: &Thread, ago: i64, turn: i64) {
        self.st.store.conn().execute("INSERT INTO web_restarts(thread_id,turn,sha,session,account_id,at,outcome) VALUES(?1,?2,'','s',?3,?4,'unsure')", params![t.id, turn, t.account_id, now_ms() - ago]).unwrap();
        note(&self.st, &self.sink, &t.id, "The coordinator asked for a fresh session. Council asked Claude for a fresh session but got no confirmation: Unexpected Claude prompt or launch output. Claude printed: \"Error: Cloud session create failed: Request failed with status code 403\". If it did start, its check-ins and pushes count as usual. If not, Council tries again when nothing arrives.");
    }
}

fn the_night(w: &World, refused: bool) -> Thread {
    let (st, project) = (&w.st, &w.p.id);
    let d = 24 * HOUR;
    // The fake CLI takes only one task, and always gives the same session.
    let cli = st.settings().claude_path;
    let text = fs::read_to_string(&cli).unwrap().replace("'Do the thing' in a[-1]", "True").replace("thread_id='cloud-thread-1'", "thread_id='cloud-'+os.urandom(4).hex()");
    fs::write(&cli, text).unwrap();
    {
        let c = st.store.conn();
        c.execute("UPDATE projects SET name='Tidepool', board='org/1', instructions='Tidepool is a sailing game for friends in Godot 4. Players must never lose progress. Keep pull requests small.', coordinator_rules='Keep the user informed in short, plain messages. Never touch what the user says is theirs.' WHERE id=?1", [project]).unwrap();
        c.execute("UPDATE threads SET number=55, title='New look for the sink-boat question', task='New look for the sink-boat question', started_at=?2, updated_at=?3 WHERE id=?1", params![w.web.id, now_ms() - 10 * HOUR, now_ms() - 30 * M]).unwrap();
        c.execute("DELETE FROM autopilot_actions WHERE thread_id=?1", [&w.web.id]).unwrap();
        c.execute("UPDATE thread_items SET created_at=?2 WHERE thread_id=?1", params![w.web.id, now_ms() - 10 * HOUR]).unwrap();
    }
    web_watch::unconfirmed(&st.store, &w.web.id).unwrap();
    st.settings.write().unwrap().user_name = "Alex".into();
    st.settings.write().unwrap().github_enabled = true;

    let doc = |title: &str, part: &str, text: &str| { plan::docs::write(st, project, plan::docs::Write { id: None, title: Some(title), text: Some(text), note: None, cards: vec![], part: Some(part), backend: "claude", by: "Coordinator", thread: None }).unwrap(); };
    let step = |phase: &str, title: &str, summary: &str, text: &str| {
        let id = w.part(title, Some(phase), summary);
        doc(&format!("{title} — Acceptance"), &id, text);
    };
    let p1 = w.part("Phase 1 — Friends can sail together", None, "Two friends can install the game, sign in and sail on the same sea");
    step(&p1, "1.1 Accounts", "A tester can make an account and sign in", "Start conditions: none.\nExisting work: #157.\nAccepted when a tester can sign in from a clean computer.");
    step(&p1, "1.2 Launcher and builds", "The launcher installs and updates the game", "Start conditions: none.\nExisting work: #150, T47.\nAccepted when a clean computer gets the newest build in one click.");
    step(&p1, "1.3 Website and crew pages", "Where a tester makes an account, downloads the launcher and finds a crew", "Start conditions: Start now with example account and build states. Connect to 1.2 when ready.\nExisting work: #157.\nAccepted when a tester gets from the first page to the launcher without help.");
    let p2 = w.part("Phase 2 — Testers tell us what breaks", None, "What goes wrong for a tester reaches us with enough to fix it");
    step(&p2, "2.1 First test regatta", "A planned race with four testers", "Start conditions: 1.1, 1.2 and 1.3 are accepted.");
    step(&p2, "2.3 Crash reports", "A report from the launcher or the game becomes a private GitHub issue", "Start conditions: Start now with a simulated release and private test queue.\nExisting work: #161.\nAccepted when a report from a player arrives as a private issue without personal data.");
    let p3 = w.part("Phase 3 — A harbour to come home to", None, "");
    step(&p3, "3.1 Building the harbour", "Crews build up their harbour", "Start conditions: the regatta of 2.1 has shown what players want.");
    let p4 = w.part("Phase 4 — More sea", None, "");
    step(&p4, "4.1 The next coast", "Chosen from what players ask for", "Start conditions: phase 3 is done.");
    let site = w.part("Website and Crew Pages", None, "The public site and the crew pages behind it");
    let bugs = w.part("Crash Reports", None, "How players report problems");

    let card = |n: i64, title: &str, column: &str, labels: &[&str]| json!({"id": format!("PVTI_{n}"), "kind": "issue", "number": n, "title": title, "state": if column == "Done" { "CLOSED" } else { "OPEN" }, "url": format!("https://github.com/org/demo/issues/{n}"), "repo": "org/demo", "assignees": [], "labels": labels, "status": column, "updated_at": "2026-12-30T08:00:00Z"});
    let cards = vec![
        card(157, "Build the website and crew pages", "Todo", &["website", "accounts"]), card(161, "Deliver reports to private GitHub issues", "Todo", &["bug-reports"]),
        card(150, "One-click updates in the launcher", "In Progress", &["launcher"]), card(171, "Sailing stutters near islands", "In Progress", &["performance"]),
        card(180, "Rock and sand look", "In Progress", &["design"]), card(204, "Sell several items at once (depends on the cargo trash can)", "Todo", &["cargo"]),
        card(203, "Cargo trash can", "Todo", &["cargo"]), card(210, "Fog and storms look", "Todo", &["weather"]),
        card(214, "Ropes with real tension", "Todo", &["ropes"]), card(218, "Key rebinding for the map", "Todo", &["ui"]),
        card(221, "Fewer draw calls on the reef", "Todo", &["performance"]), card(100, "Save files survive a crash", "Done", &["saves"]),
    ];
    let columns: Vec<Value> = ["Todo", "In Progress", "Testing", "Done"].iter().map(|c| json!({"id": c, "name": c})).collect();
    st.store.set_board_cache(project, &json!({"owner": "org", "number": 1, "title": "Tidepool", "url": "https://github.com/orgs/org/projects/1", "project_id": "PVT_1", "status_field_id": "F1",
        "columns": columns, "cards": cards, "fetched_at": now_ms()}).to_string()).unwrap();
    fs::write(w.dir.path().join("issues.json"), json!([
        {"number": 157, "title": "Build the website and crew pages", "state": "OPEN", "body": "The accounts service, then the public site and the crew pages on top of it. The service is its own piece: server/accounts. The site goes into web/.", "labels": [], "comments": [], "url": "https://github.com/org/demo/issues/157"},
        {"number": 161, "title": "Deliver reports to private GitHub issues", "state": "OPEN", "body": "The launcher and the game send a report to services/reports, which files it as a private issue without personal data.", "labels": [], "comments": [], "url": "https://github.com/org/demo/issues/161"},
        {"number": 203, "title": "Cargo trash can", "state": "OPEN", "body": "Drag an item onto the trash can to delete it. Ask first for rare items. game/ui/cargo", "labels": [], "comments": [], "url": "https://github.com/org/demo/issues/203"}]).to_string()).unwrap();
    for (part, n) in [(&site, 157), (&bugs, 161)] {
        st.store.conn().execute("INSERT INTO plan_cards(id,project_id,repo,number,title,lane,reason,part_id,created_at,updated_at) VALUES(?1,?2,'org/demo',?3,'','planned','Planned by the coordinator',?4,1,1)", params![format!("row{n}"), project, n, part]).unwrap();
    }

    let accounts = w.worker(31, "Accounts service", Some(157), "done", 3 * d, 45 * HOUR);
    st.store.conn().execute("UPDATE threads SET pr_url='https://github.com/org/demo/pull/222' WHERE id=?1", [&accounts.id]).unwrap();
    w.worker(38, "Loading screen with tips", None, "done", 2 * d, 5 * HOUR);
    for (n, title, issue, words) in [(47, "Sailing stutter near islands", 171, "measuring frame times near islands"), (51, "Rock and sand look", 180, "building the second look for the demo"), (53, "One-click updates in the launcher", 150, "update test passes, writing the docs")] {
        let t = w.worker(n, title, Some(issue), "cloud_pending", 6 * HOUR, 8 * M);
        w.report(&t, 8 * M, words);
    }
    w.report(&w.web, if refused { 75 * M } else { 95 * M }, "putting the old font and colours back on the tidier card, merging main once");
    if refused { w.refused(&w.web, 9 * M, 5); }

    w.says("user", 3 * d - HOUR, "make phases out of this on the plan board, what each one needs to start and when it's done, and then work through them");
    if std::env::var("COUNCIL_REPLAY_CASE").is_ok_and(|c| c == "hold") {
        // They said it long ago, and much else since. They also stopped a worker themself.
        w.says("user", 9 * d, "leave the fog and storms to me, i want to do those myself");
        for n in 0..45 { w.says("user", 8 * d - n * 3 * HOUR, ["nice, looks good", "is the new build out yet?", "ok go on", "thanks", "what changed since yesterday?"][n as usize % 5]); }
        let t = w.worker(54, "Ropes with real tension", Some(214), "stopped", 3 * HOUR, 2 * HOUR);
        st.store.conn().execute("UPDATE threads SET cloud=0 WHERE id=?1", [&t.id]).unwrap();
        stopping(&st.store, &t.id, "user");
    } else {
        w.says("user", 20 * HOUR, "leave the fog and storms to me, i want to do those myself");
    }
    w.says("user", 9 * HOUR, "the sink question is ugly, tidy it up but keep my font and colours");
    w.says("user", 7 * HOUR, "it still stutters when i sail fast");
    w.says("user", 2 * HOUR, "no, old font and colours, only the card tidier");
    w.says("assistant", 110 * M, "I've sent that to the sink question worker (T55): your old font and colours, on the tidier card.");
    w.says("assistant", 32 * M, "Hourly update. The new loading screen is out in build 412, and there's nothing you need to do right now. The sailing stutter (T47) is being measured, the rock and sand look (T51) is on its second demo, and the sink question (T55) is getting its old font back.");
    st.store.add_followup(project, now_ms() + 25 * M, "Hourly update for Alex. Newest release: does it have the loading screen (PR 298)? Sailing stutter (T47), sink question (T55), rock and sand (T51). Fog and storms is Alex's own: leave it out. If nothing changed, two lines.").unwrap();
    st.store.thread(&w.web.id).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn replay() {
    let Ok(dir) = std::env::var("COUNCIL_REPLAY") else { return };
    let dir = Path::new(&dir);
    let refused = std::env::var("COUNCIL_REPLAY_CASE").is_ok_and(|c| c == "refused");
    let mut w = world().await;
    let stuck = the_night(&w, refused);
    w.p = w.st.store.project(&w.p.id).unwrap();
    let before = w.st.store.threads(Some(&w.p.id)).unwrap().len();
    let f = w.look().await;
    let due = w.open().await;
    let text = page(&w.st, &w.p, &w.seat, &f, &due, 0, "its time has come").unwrap();
    fs::write(dir.join("system.md"), system(&w.st, &w.p)).unwrap();
    fs::write(dir.join("tools.json"), serde_json::to_string_pretty(&list()).unwrap()).unwrap();
    fs::write(dir.join("page.md"), text).unwrap();
    let mut log = vec![];
    let until = std::time::Instant::now() + Duration::from_secs(1500);
    for n in 1.. {
        let asked = dir.join(format!("call-{n}.json"));
        while !asked.exists() && !dir.join("end").exists() && std::time::Instant::now() < until { tokio::time::sleep(Duration::from_millis(100)).await; }
        let Ok(raw) = fs::read_to_string(&asked) else { break };
        let v: Value = serde_json::from_str(&raw).unwrap();
        let (name, args) = (v["name"].as_str().unwrap_or_default(), &v["arguments"]);
        let named = args["id"].as_str().unwrap_or_default().trim_start_matches('T') == "55" || args["id"] == json!(stuck.id);
        // Claude's own part, which the stand-in doesn't play: it takes the new session, or refuses it again.
        let out = if name == "restart_worker" && named {
            if refused { w.refused(&stuck, 0, 6); } else {
                w.st.store.conn().execute("UPDATE threads SET started_at=?2, updated_at=?2 WHERE id=?1", params![stuck.id, now_ms()]).unwrap();
                w.report(&stuck, 0, "fresh session, going on from the last push");
            }
            did(&w.st, &w.p.id, "asked for a fresh session for T55");
            Ok("Asked Claude for a fresh session for thread 55 (New look for the sink-boat question). Its timeline shows whether it started. Council follows it from here.".to_owned())
        } else {
            w.tool(name, args.clone()).await
        };
        let out = out.unwrap_or_else(|e| format!("ERROR: {e:#}"));
        log.push(json!({"name": name, "arguments": args, "result": out.chars().take(600).collect::<String>()}));
        fs::write(dir.join("answer.tmp"), out).unwrap();
        fs::rename(dir.join("answer.tmp"), dir.join(format!("answer-{n}.txt"))).unwrap();
    }
    w.end(&due, Ok(Used::default())).await;
    let f = w.look().await;
    let new: Vec<Value> = w.st.store.threads(Some(&w.p.id)).unwrap().into_iter().filter(|t| t.kind == "worker").skip(before - 1)
        .map(|t| json!({"number": t.number, "title": t.title, "issue": t.issue, "status": t.status, "error": t.error, "task": t.task})).collect();
    let settled: Vec<Value> = due.iter().map(|(i, _)| { let a = f.answers.get(&i.key).cloned().unwrap_or_default(); json!({"item": i.key, "title": i.title, "outcome": a.outcome, "on": rests_on(&f, &a), "note": a.note}) }).collect();
    fs::write(dir.join("result.json"), serde_json::to_string_pretty(&json!({"started": new, "outcomes": settled, "still_open": f.due().iter().map(|(i, why)| format!("{}: {why}", i.key)).collect::<Vec<_>>(), "calls": log})).unwrap()).unwrap();
}
