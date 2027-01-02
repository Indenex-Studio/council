//! Ways in which a check could act twice, act against the user, or let work stand still unnoticed.
//! They come from the review of the first version, in which most of them failed.
use super::*;

fn key_of(id: &str) -> String { format!("step-{}", &id.replace('-', "")[..8]) }

/// A session runs out of usage after it started a worker. The next account must not get the same old page.
#[tokio::test(flavor = "multi_thread")]
async fn usage_limit_after_acting_runs_the_same_page_again() {
    let mut w = world().await;
    Arc::get_mut(&mut w.st).expect("only one").mcp_helper = Some("/bin/true".into());
    let phase = w.part("Phase 1", None, "");
    w.part("1.1 Website", Some(&phase), "");
    w.st.store.add_account(BackendKind::Claude, "Second", Some(&w.dir.path().join("second-home"))).unwrap();
    let log = w.dir.path().join("asked");
    let cli = w.dir.path().join("check-claude");
    std::fs::write(&cli, format!(r#"#!/usr/bin/env python3
import sys,os,json,time
p=sys.stdin.read()
log={log:?}
n=len(os.listdir(log)) if os.path.isdir(log) else 0
os.makedirs(log,exist_ok=True)
open(log+'/'+str(n),'w').write(p)
time.sleep(4)
if n==0:
    print(json.dumps({{"type":"result","subtype":"success","is_error":True,"result":"Claude AI usage limit reached|4102444800","session_id":"x","usage":{{"input_tokens":5000,"output_tokens":900}}}}))
else:
    print(json.dumps({{"type":"result","subtype":"success","is_error":False,"result":"ok","session_id":"y","usage":{{"input_tokens":1,"output_tokens":1}}}}))
"#)).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let old = w.st.settings().claude_path;
    let due = w.open().await;
    let text = page(&w.st, &w.p, &w.seat, &w.look().await, &due, 0, "x").unwrap();
    w.st.settings.write().unwrap().claude_path = cli.to_string_lossy().into_owned();
    let (st, p, seat) = (w.st.clone(), w.p.clone(), w.seat.clone());
    let run = tokio::spawn(async move { ask(&st, &p, &seat, &text).await });
    let task = |t: &str| json!({"title": t, "task": "Build the website", "visual": false, "backend": "claude", "cloud": true, "files": ["web/"]});
    let wait = |n: usize| { let log = log.clone(); async move { for _ in 0..200 { if std::fs::read_dir(&log).map_or(0, |d| d.count()) > n { return true; } tokio::time::sleep(Duration::from_millis(50)).await; } false } };
    assert!(wait(0).await, "the first session never ran");
    w.st.settings.write().unwrap().claude_path = old.clone();
    w.tool("spawn_worker", task("Website 1.1")).await.unwrap();
    w.st.settings.write().unwrap().claude_path = cli.to_string_lossy().into_owned();
    let second = wait(1).await;
    w.st.settings.write().unwrap().claude_path = old;
    assert!(run.await.unwrap().is_err(), "the check is over");
    assert_eq!(live(&w.st, &w.p.id, |l| (l.used.output, l.wanted)), (900, true), "what it used is known, and the next check comes soon");
    let read = |n: &str| std::fs::read_to_string(log.join(n)).unwrap_or_default();
    assert!(!second || read("0") != read("1"), "a second session got the same page after the first one had acted");
}

/// The chat's own process ends while a check runs.
#[tokio::test(flavor = "multi_thread")]
async fn the_chat_ending_takes_the_checks_tools_away() {
    let mut w = world().await;
    Arc::get_mut(&mut w.st).expect("only one").mcp_helper = Some("/bin/true".into());
    w.part("Phase 1", None, "");
    w.open().await;
    let m = crate::mcp::launch_for(&w.st, Owner::Check, &w.p.id, &w.seat.id).unwrap();
    let token = &m.env[1].1;
    assert!(w.st.grants.get(token).is_some());
    // What worker::finish does when the coordinator's local session ends for any reason.
    w.st.grants.revoke_thread(&w.seat.id);
    assert!(w.st.grants.get(token).is_some(), "the check lost its tools because the chat's process ended");
}

/// The user presses Stop on a local worker.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_says_that_the_user_stopped_it() {
    let w = world().await;
    let t = w.st.store.create_thread(&w.p.id, "Fog", "Fog", "claude", w.web.account_id.as_deref().unwrap(), None, "edit_in_worktree", "coordinator").unwrap();
    w.st.store.conn().execute("UPDATE threads SET status='stopped', session_id='s', started_at=?2, updated_at=?2 WHERE id=?1", params![t.id, now_ms() - 20 * MINUTE]).unwrap();
    let f = w.look().await;
    let i = f.item(&format!("T{}", t.number)).expect("an item");
    assert!(i.facts.to_lowercase().contains("user") || i.facts.contains(&w.st.settings().user_name), "nothing says who stopped it: {}", i.facts);
}

/// Only the user gets it going again, whatever a check thinks.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_the_user_stopped_stays_stopped() {
    let w = world().await;
    w.part("Phase 1", None, "");
    w.set("UPDATE threads SET status='stopped', updated_at=1 WHERE id=?1", &w.web);
    stopping(&w.st.store, &w.web.id, "user");
    let key = format!("T{}", w.web.number);
    assert!(w.look().await.item(&key).unwrap().facts.contains("stopped it themself"));
    w.open().await;
    for (name, args) in [("restart_worker", json!({"id": key})), ("message_worker", json!({"id": key, "text": "go on"}))] {
        assert!(w.tool(name, args).await.unwrap_err().to_string().contains("only they get it going again"));
    }
    stopping(&w.st.store, &w.web.id, "coordinator");
    assert!(w.look().await.item(&key).unwrap().facts.contains("You stopped it"));
}

/// A hold that was recorded with hold_pr.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_shows_a_recorded_hold() {
    let w = world().await;
    let t = w.st.store.create_thread(&w.p.id, "Fog", "Fog", "claude", w.web.account_id.as_deref().unwrap(), None, "edit_in_worktree", "coordinator").unwrap();
    w.st.store.conn().execute("UPDATE threads SET status='idle', session_id='s', started_at=?2, updated_at=?2 WHERE id=?1", params![t.id, now_ms() - 5 * HOUR]).unwrap();
    super::super::super::auto_publish::set_aside(&w.st, &t.id, "The user wants to look at it first").unwrap();
    let due = w.open().await;
    let f = w.look().await;
    let text = page(&w.st, &w.p, &w.seat, &f, &due, 0, "x").unwrap();
    assert!(text.contains("look at it first"), "the hold isn't on the page");
}

/// The user's own words are older than their last ten messages.
#[tokio::test(flavor = "multi_thread")]
async fn a_hold_outlives_ten_messages_and_a_day() {
    let w = world().await;
    let phase = w.part("Phase 1", None, "");
    let id = w.part("1.1 Fog and storms", Some(&phase), "");
    let add = |ago: i64, text: &str| { let it = w.st.store.add_item(&w.seat.id, "user", "You", text, None, None, None).unwrap(); w.st.store.conn().execute("UPDATE thread_items SET created_at=?2 WHERE id=?1", params![it.id, now_ms() - ago]).unwrap(); };
    add(5 * HOUR, "leave the fog and storms to me, i want to do those myself");
    for n in 0..10 { add((60 - n) * MINUTE, &format!("message {n}")); }
    let due = w.open().await;
    let text = page(&w.st, &w.p, &w.seat, &w.look().await, &due, 0, "x").unwrap();
    let first = text.contains("leave the fog");
    w.settle(json!({"items": [key_of(&id)], "outcome": "waiting", "user_words": "leave the fog and storms to me", "note": "On hold by the user"})).await;
    w.earlier(25 * 60);
    let due = w.open().await;
    let text = page(&w.st, &w.p, &w.seat, &w.look().await, &due, 0, "x").unwrap();
    assert!(first && text.contains("leave the fog"), "first page has the words: {first}; page after a day has them: {}", text.contains("leave the fog"));
}

/// A step waits for a card that nobody works on and that no check asks about, for ten days.
#[tokio::test(flavor = "multi_thread")]
async fn waiting_for_a_card_that_never_moves_is_told() {
    let mut w = world().await;
    let phase = w.part("Phase 1", None, "");
    let id = w.part("1.1 Website", Some(&phase), "");
    {
        let c = w.st.store.conn();
        c.execute("UPDATE projects SET board='org/1' WHERE id=?1", [&w.p.id]).unwrap();
    }
    w.st.settings.write().unwrap().github_enabled = true;
    w.p = w.st.store.project(&w.p.id).unwrap();
    for column in ["Testing", "Icebox"] {
        let board = json!({"owner": "org", "number": 1, "title": "B", "url": "u", "project_id": "P", "status_field_id": "F",
            "columns": [{"id": "Todo", "name": "Todo"}, {"id": "Icebox", "name": "Icebox"}, {"id": "Testing", "name": "Testing"}, {"id": "Done", "name": "Done"}],
            "cards": [{"id": "c1", "kind": "issue", "number": 7, "title": "Old idea", "state": "OPEN", "url": "https://github.com/org/demo/issues/7", "repo": "org/demo", "assignees": [], "labels": [], "status": column, "updated_at": "2026-12-01T08:00:00Z"}], "fetched_at": now_ms()});
        w.st.store.set_board_cache(&w.p.id, &board.to_string()).unwrap();
        w.open().await;
        let said = w.settle(json!({"items": [key_of(&id)], "outcome": "waiting", "on": "#7", "note": "needs it"})).await;
        if column == "Icebox" {
            // It is ready to be started, so the checks ask about the card itself.
            assert_eq!(w.due().await, ["#7"], "{said}");
            continue;
        }
        assert!(said.contains("Nobody is working on #7"), "{column}: {said}");
        // It was worth waiting for once, and isn't any more.
        keep(&w.st.store, &w.p.id, &key_of(&id), &Answer { first_at: now_ms(), outcome: "waiting".into(), target: "C:7".into(), note: "needs it".into(), at: now_ms(), ..Default::default() }).unwrap();
        assert!(w.look().await.due()[0].1.contains("nobody is working on #7"), "{column}");
    }
}

/// The same reason in words, given again and again for days.
#[tokio::test(flavor = "multi_thread")]
async fn a_reason_repeated_for_days_reaches_the_user() {
    let w = world().await;
    let id = w.part("Phase 1", None, "");
    for _ in 0..150 {
        let due = w.open().await;
        assert!(!due.is_empty());
        w.settle(json!({"items": [key_of(&id)], "outcome": "waiting", "note": "Not now"})).await;
        w.end(&due, Ok(Used::default())).await;
        w.earlier(31);
    }
    let (said, open): (usize, i64) = (w.said("don't get this going"), w.st.store.conn().query_row("SELECT first_at FROM round_items", [], |r| r.get(0)).unwrap());
    assert!(said > 0, "open for {} and the user never heard", ago(now_ms(), open));
}

/// A step is called done because of a finished worker that had nothing to do with it.
#[tokio::test(flavor = "multi_thread")]
async fn done_by_an_unrelated_worker() {
    let w = world().await;
    let id = w.part("Phase 1", None, "");
    w.set("UPDATE threads SET status='done', title='Loading screen tips' WHERE id=?1", &w.web);
    let due = w.open().await;
    w.settle(json!({"items": [key_of(&id)], "outcome": "done", "on": format!("T{}", w.web.number), "note": "x"})).await;
    w.end(&due, Ok(Used::default())).await;
    w.earlier(20 * 24 * 60);
    assert!(!w.due().await.is_empty() || w.said("regular check") > 0, "closed for good, and nobody was told");
}

/// The facts can't be read after the session, so what it did must still reach the user.
#[tokio::test(flavor = "multi_thread")]
async fn pause_during_a_check() {
    let w = world().await;
    let phase = w.part("Phase 1", None, "");
    w.part("1.1", Some(&phase), "");
    w.open().await;
    super::super::super::pause::pause(&w.st, &w.sink, &w.p.id, None).await.unwrap();
    let before = w.st.store.threads(Some(&w.p.id)).unwrap().len();
    let _ = w.tool("spawn_worker", json!({"title": "x", "task": "Do the thing", "visual": false, "backend": "claude", "cloud": true, "files": ["x"]})).await;
    let all = w.st.store.threads(Some(&w.p.id)).unwrap();
    assert!(all.len() == before || all.iter().all(|t| t.id == w.web.id || t.kind != "worker" || t.status == "queued"));
}

fn awake(w: &World) { live(&w.st, &w.p.id, |l| l.since = now_ms() - 2 * HOUR); }

/// Neither as its replacement nor under another name, until the user says so.
#[tokio::test(flavor = "multi_thread")]
async fn work_the_user_stopped_isnt_started_anew() {
    let w = world().await;
    w.part("Phase 1", None, "");
    let t = w.st.store.create_thread(&w.p.id, "Fog", "Fog", "claude", w.web.account_id.as_deref().unwrap(), None, "edit_in_worktree", "coordinator").unwrap();
    w.st.store.conn().execute("UPDATE threads SET status='stopped', session_id='s', issue=9, branch='council/fog', started_at=?2, updated_at=?2 WHERE id=?1", params![t.id, now_ms() - 20 * MINUTE]).unwrap();
    w.st.store.add_item(&w.seat.id, "user", "You", "please do the fog now", None, None, None).unwrap();
    w.st.store.conn().execute("UPDATE thread_items SET created_at=created_at-5000 WHERE thread_id=?1", [&w.seat.id]).unwrap();
    stopping(&w.st.store, &t.id, "user");
    let key = format!("T{}", t.number);
    w.open().await;
    let task = |title: &str, more: Value| {
        let mut v = json!({"title": title, "task": "Do the thing", "visual": false, "backend": "claude", "cloud": true, "files": ["x"]});
        for (k, x) in more.as_object().unwrap() { v[k] = x.clone(); }
        v
    };
    let before = w.st.store.threads(Some(&w.p.id)).unwrap().len();
    for args in [task(&format!("Mist (replaces {key})"), json!({})), task("fog", json!({})), task("Mist", json!({"issue": 9})), task("Mist", json!({"start_from_branch": "council/fog"})),
        // They wrote that before they stopped it.
        task("Fog", json!({"user_words": ["please do the fog now"]}))] {
        let said = w.tool("spawn_worker", args).await.unwrap_err().to_string();
        assert!(said.contains("themself"), "{said}");
    }
    assert!(w.tool("mark_worker_done", json!({"id": key, "not_needed": true, "reason": "x"})).await.is_err(), "closing it would hide the stop");
    assert_eq!(w.st.store.threads(Some(&w.p.id)).unwrap().len(), before);

    // It is theirs, so it isn't asked about all day, and they aren't told that nobody is on it.
    w.settle(json!({"items": [key], "outcome": "waiting", "note": "They stopped it"})).await;
    w.earlier(20 * 60);
    assert!(!w.due().await.contains(&key));
    w.earlier(3 * 24 * 60);
    awake(&w);
    idle(&w.st, &w.sink, &w.p, &w.seat, &w.look().await).unwrap();
    assert!(!w.st.store.items(&w.seat.id, None).unwrap().iter().any(|i| i.text.contains("Nobody has worked") && i.text.contains(&format!("{key} "))));

    let it = w.st.store.add_item(&w.seat.id, "user", "You", "ok go on with the fog, but softer", None, None, None).unwrap();
    w.st.store.conn().execute("UPDATE thread_items SET created_at=created_at+5000 WHERE id=?1", [&it.id]).unwrap();
    w.tool("spawn_worker", task(&format!("Fog (replaces {key})"), json!({"user_words": ["go on with the fog, but softer"]}))).await.unwrap();
}

/// One notice a day for a project, and in time every item is named.
#[tokio::test(flavor = "multi_thread")]
async fn standstill_is_told_once_a_day_and_names_everything() {
    let w = world().await;
    let phase = w.part("Phase 1", None, "");
    let ids: Vec<String> = (1..=12).map(|n| w.part(&format!("1.{n} Thing{n}x"), Some(&phase), "")).collect();
    let due = w.open().await;
    for id in &ids { w.settle(json!({"items": [key_of(id)], "outcome": "waiting", "note": "Not now"})).await; }
    w.end(&due, Ok(Used::default())).await;
    for (n, id) in ids.iter().enumerate() { w.st.store.conn().execute("UPDATE round_items SET first_at=?2 WHERE item=?1", params![key_of(id), now_ms() - 24 * HOUR + n as i64 * 10 * MINUTE]).unwrap(); }
    let pass = |minutes: i64| { w.st.store.conn().execute("UPDATE round_items SET first_at=first_at-?1, told=max(0,told-?1)", [minutes * MINUTE]).unwrap(); };
    for _ in 0..12 {
        awake(&w);
        idle(&w.st, &w.sink, &w.p, &w.seat, &w.look().await).unwrap();
        pass(10);
    }
    assert_eq!(w.said("Nobody has worked on this"), 1);
    for _ in 0..2 {
        pass(25 * 60);
        awake(&w);
        idle(&w.st, &w.sink, &w.p, &w.seat, &w.look().await).unwrap();
    }
    assert_eq!(w.said("Nobody has worked on this"), 3);
    for n in 1..=12 { assert!(w.said(&format!("Thing{n}x\" (")) > 0, "{n}"); }
}

/// The page cuts long messages off, and takes what it shows back as a quote.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_hold_can_be_given_again() {
    let w = world().await;
    let key = key_of(&w.part("Phase 1", None, ""));
    let long = format!("leave the fog to me {}", (0..120).map(|n| format!("word{n}")).collect::<Vec<_>>().join(" "));
    let it = w.st.store.add_item(&w.seat.id, "user", "You", &long, None, None, None).unwrap();
    w.st.store.conn().execute("UPDATE thread_items SET created_at=?2 WHERE id=?1", params![it.id, now_ms() - 60 * HOUR]).unwrap();
    w.open().await;
    for words in [long.clone(), clip(&long, 400)] {
        let said = w.settle(json!({"items": [key], "outcome": "waiting", "user_words": words, "note": "hold"})).await;
        assert!(!said.contains("NOT accepted"), "{said}");
        assert_eq!(answers(&w.st.store, &w.p.id).unwrap()[&key].words, long, "kept whole");
    }
}
