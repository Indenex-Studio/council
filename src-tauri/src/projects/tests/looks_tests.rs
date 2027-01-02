//! Graphical work from the request to its review: the user's own words, looks on a card, their pick,
//! and the pictures its reviewer compares (`looks`).
use super::*;
use crate::mcp::{tools, Grant, Owner};
use std::fs;

const COMPLAINT: &str = "The rain looks awful. It’s   extremely white\nand streaky, make it look real!";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nbell";
const WEBM: &[u8] = b"\x1a\x45\xdf\xa3webm";

struct Rig {
    _d: tempfile::TempDir,
    st: Arc<AppState>,
    project: Project,
    seat: Thread,
    t: Thread,
}

/// A coordinator whose user complained, and a graphical worker with its own worktree on this computer.
fn rig(looks: serde_json::Value) -> Rig {
    let (d, st, _sink, _, project) = setup(true);
    st.settings.write().unwrap().notifications = false;
    let accounts = st.store.accounts().unwrap();
    let account = |kind| accounts.iter().find(|a| a.kind == kind).unwrap().id.clone();
    let mut input = project_input(&project);
    input.coordinator_account_id = Some(account(BackendKind::Claude));
    let project = update_project(&st, &project.id, input).unwrap();
    let seat = coordinator::seat(&st, &project, "coordinator").unwrap();
    st.store.add_item(&seat.id, "user", "Justin", &format!("Hi. {COMPLAINT} Thanks"), None, None, None).unwrap();
    st.store.add_item(&seat.id, "assistant", "Coordinator", "I will fix the rain's angle.", None, None, None).unwrap();
    let wt = worktree_dir(&st, &project.id, "codex/rain");
    fs::create_dir_all(wt.parent().unwrap()).unwrap();
    git::add_worktree(&d.path().join("repo"), &wt, "codex/rain", "main").unwrap();
    let t = st.store.create_configured_thread(&project.id, "Rain", "Fix the rain's angle.", "codex", &account(BackendKind::Codex), None, "edit_in_worktree",
        "coordinator", "worker", &json!({"files": ["src/rain"]}), &json!({}), false, false).unwrap();
    st.store.reserve_branch(&t.id, &project, "codex/rain", "main").unwrap();
    st.store.set_thread_worktree(&t.id, wt.to_str().unwrap(), Some("codex/rain"), Some("main")).unwrap();
    st.store.set_thread_visual(&t.id, true).unwrap();
    looks::enrol(&st.store, &t, Some(&looks), false).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    Rig { _d: d, st, project, seat, t }
}

fn asked() -> serde_json::Value {
    json!({"words": [COMPLAINT], "tweak": null, "earlier": null, "source": null})
}

impl Rig {
    async fn call(&self, owner: Owner, tool: &str, args: serde_json::Value) -> Result<String> {
        let thread_id = if owner == Owner::Worker { &self.t.id } else { &self.seat.id }.clone();
        tools::call(&self.st, &Grant { owner, project_id: self.project.id.clone(), thread_id }, tool, &args).await
    }

    async fn refused(&self, owner: Owner, tool: &str, args: serde_json::Value, why: &str) {
        let e = format!("{:#}", self.call(owner, tool, args).await.unwrap_err());
        assert!(e.contains(why), "{tool}: {e}");
    }

    fn add(&self, kind: &str, bytes: &[u8], caption: &str) -> String {
        let v = crate::visuals::add_bytes(&self.st, &self.project.id, bytes, kind, caption, "Worker").unwrap();
        self.st.store.conn().execute("UPDATE visuals SET thread_id=?1 WHERE id=?2", [&self.t.id, &v.id]).unwrap();
        v.id
    }

    fn look(&self, name: &str) -> serde_json::Value {
        json!({"name": name, "note": format!("{name} costs little"), "images": [self.add("concept", PNG, name)]})
    }

    fn three(&self) -> serde_json::Value {
        json!({"question": "Which rain?", "looks": [self.look("Drizzle"), self.look("Downpour"), self.look("Mist")], "recommended": 1})
    }

    async fn answer(&self, answer: &str) -> crate::store::Decision {
        let card = self.st.store.open_decisions().unwrap().pop().unwrap();
        coordinator::answer_decision(self.st.clone(), self.st.sink(), &card.id, answer).await.unwrap();
        self.st.store.decision(&card.id).unwrap()
    }

    fn brief(&self) -> String {
        effective_instructions(&self.st, &self.st.store.thread(&self.t.id).unwrap()).unwrap()
    }

    fn wt(&self) -> PathBuf {
        worktree_dir(&self.st, &self.project.id, "codex/rain")
    }
}

/// Nobody has to remember to word such a task well: a request that leaves out what the user said, or
/// says it in other words, starts nothing.
#[tokio::test]
async fn graphical_work_starts_only_with_the_users_own_words() {
    let r = rig(asked());
    let before = r.st.store.threads(Some(&r.project.id)).unwrap().len();
    for (extra, why) in [
        (json!({}), "say whether this is graphical work"),
        (json!({"visual": true}), "needs user_words"),
        (json!({"visual": true, "user_words": ["Fix the angle of the rain"]}), "the user never wrote"),
        // What the coordinator said isn't the user's.
        (json!({"visual": true, "user_words": ["I will fix the rain's angle."]}), "the user never wrote"),
        (json!({"visual": true, "user_words": [" "]}), "Empty quote"),
        (json!({"visual": true, "user_words": [COMPLAINT], "small_tweak": " "}), "small_tweak says why"),
        (json!({"visual": false, "user_words": [COMPLAINT]}), "only goes with visual=true"),
    ] {
        let mut args = json!({"title": "Rain slant", "task": "Make the rain fall at an angle."});
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        r.refused(Owner::Coordinator, "spawn_worker", args, why).await;
    }
    assert_eq!(r.st.store.threads(Some(&r.project.id)).unwrap().len(), before);

    let ask = |args| looks::request(&r.st, &r.project.id, &args).unwrap();
    // Line breaks and curly quotes may change on the way.
    let quote = "It's extremely white and streaky";
    assert_eq!(ask(json!({"visual": true, "user_words": [quote]})).unwrap(), json!({"words": [quote], "tweak": null, "earlier": null, "source": null}));
    assert_eq!(ask(json!({"title": "Rain", "task": "x", "visual": false})), None);
    assert_eq!(ask(json!({"title": "Train brain", "task": "Look at the login test."})), None);
    // Work that goes on from this worker's branch keeps its words and its pick.
    let next = ask(json!({"visual": true, "start_from_branch": "codex/rain"})).unwrap();
    assert_eq!(next, json!({"words": [COMPLAINT], "tweak": null, "earlier": r.t.id, "source": "codex/rain"}));
}

#[tokio::test]
async fn the_user_picks_a_look_before_it_is_built_and_the_reviewer_compares_it() {
    let r = rig(asked());
    let brief = r.brief();
    for part in ["> The rain looks awful.", "> and streaky, make it look real!", "You may replace the present approach", "`.council/looks/`", "request_look_pick"] {
        assert!(brief.contains(part), "{part}: {brief}");
    }
    assert!(!brief.contains("Concept first"), "{brief}");

    // Nothing gets past the pick.
    let sign = json!({"question": "Fine?"});
    r.add("final", PNG, "Too early");
    r.refused(Owner::Worker, "request_visual_signoff", sign.clone(), "hasn't picked a look yet").await;
    assert!(looks::review_held(&r.st, &r.t).unwrap().unwrap().contains("hasn't picked"));
    let review = json!({"title": "Review", "task": "Review it", "review_of": r.t.id, "permission_profile": "read_only", "backend": "claude", "cloud": false});
    r.refused(Owner::Coordinator, "spawn_worker", review.clone(), "hasn't picked").await;

    // Three looks that can be judged, each with a picture of its own.
    let all = r.three();
    let two = json!({"question": "Which?", "looks": [all["looks"][0], all["looks"][1]]});
    r.refused(Owner::Worker, "request_look_pick", two, "Show 3 to 4 looks").await;
    let mut same = all.clone();
    same["looks"][1]["images"] = same["looks"][0]["images"].clone();
    r.refused(Owner::Worker, "request_look_pick", same, "belongs to one look").await;
    let mut clip = all.clone();
    clip["looks"][2]["images"] = json!([r.add("concept", WEBM, "Mist")]);
    r.refused(Owner::Worker, "request_look_pick", clip, "has to be a still image").await;

    // The demo stays apart from the project: committed, changed or new files count.
    let wt = r.wt();
    fs::write(wt.join("a.txt"), "changed").unwrap();
    r.refused(Owner::Worker, "request_look_pick", all.clone(), "already changes a.txt").await;
    git::git(&wt, &["commit", "-qam", "early"]).unwrap();
    r.refused(Owner::Worker, "request_look_pick", all.clone(), "already changes a.txt").await;
    git::git(&wt, &["reset", "-q", "--hard", "main"]).unwrap();
    fs::create_dir_all(wt.join(".council/looks")).unwrap();
    fs::write(wt.join(".council/looks/rain.html"), "demo").unwrap();
    r.call(Owner::Worker, "request_look_pick", all.clone()).await.unwrap();
    r.refused(Owner::Worker, "request_look_pick", all.clone(), "still has the last card").await;
    assert!(r.brief().contains("Wait") || r.brief().contains("End your turn"));
    let card = r.st.store.open_decisions().unwrap().pop().unwrap();
    assert_eq!((card.options, card.recommended, card.looks_for.as_deref()), (vec!["Drizzle".into(), "Downpour".into(), "Mist".into()], Some(1), Some(r.t.id.as_str())));
    assert_eq!((card.looks.unwrap(), card.signoff_for), (all["looks"].clone(), None));

    r.answer("Drizzle\nChange: wetter ground").await;
    let brief = r.brief();
    assert!(brief.contains("The user picked the look \"Drizzle\"") && brief.contains("> wetter ground") && !brief.contains("Make at least"), "{brief}");
    let status = |i: usize| r.st.store.visual(all["looks"][i]["images"][0].as_str().unwrap()).unwrap().status;
    assert_eq!((status(0), status(1)), ("approved".into(), "new".into()));
    assert!(looks::summary(&r.st, &r.t).unwrap().contains("Drizzle"));

    // A picture from before the pick is not the result.
    assert!(looks::review_held(&r.st, &r.t).unwrap().unwrap().contains("none was shared yet"));
    let (was, is) = (r.add("final", PNG, "Rain before"), r.add("final", PNG, "Rain now"));
    r.st.store.pair_visuals(&was, &is).unwrap();
    let pick = all["looks"][0]["images"][0].as_str().unwrap();
    r.st.store.set_visual_source(pick, "abc:.council/visuals/drizzle.png").unwrap();
    assert_eq!(looks::review_held(&r.st, &r.t).unwrap(), None);
    let told = looks::review(&r.st, &r.t, true).unwrap();
    for part in ["> The rain looks awful.", "\"Drizzle\"", "> wetter ground", "`git show 'abc:.council/visuals/drizzle.png'`", "(Rain now)\n  before: not in the repository", "can still be seen in the real result", "doesn't look like the pick"] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!told.contains("- not in the repository, so you can't open it (Rain before)") && !told.contains("Downpour") && !told.contains("Too early"), "{told}");
    assert!(looks::review(&r.st, &r.t, false).unwrap().contains(r.st.paths.data.to_str().unwrap()), "a reviewer on this computer opens Council's copy");
}

#[tokio::test]
async fn none_of_these_asks_for_other_looks_in_the_users_words() {
    let r = rig(asked());
    r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap();
    r.answer("Still too white.\nLook at real rain").await;
    let brief = r.brief();
    assert!(brief.contains("picked none of the looks") && brief.contains("> Look at real rain") && brief.contains("Make at least"), "{brief}");
    assert!(looks::signoff_held(&r.st, &r.t).unwrap().is_some());
    // One better look is enough now.
    let one = json!({"question": "Better?", "looks": [r.look("Grey drizzle")]});
    r.call(Owner::Worker, "request_look_pick", one).await.unwrap();
    r.answer("Grey drizzle").await;
    assert_eq!(looks::signoff_held(&r.st, &r.t).unwrap(), None);
}

/// The coordinator asks for a cloud worker and passes the answer on. What it writes can't replace
/// what the user said.
#[tokio::test]
async fn the_pick_reaches_the_worker_in_the_users_words() {
    let r = rig(asked());
    let mut ask = r.three();
    ask["id"] = json!(r.t.id);
    r.call(Owner::Coordinator, "request_look_pick", ask).await.unwrap();
    r.answer("Mist\nChange: keep the puddles").await;
    let notes = r.st.store.items(&r.seat.id, None).unwrap();
    assert!(notes.iter().any(|i| i.text.contains("message_worker now") && i.text.contains("\"Mist\"")), "{notes:?}");
    for text in ["Go on with the fog.", "And be quick."] {
        r.call(Owner::Coordinator, "message_worker", json!({"id": r.t.id, "text": text})).await.unwrap();
    }
    let sent: Vec<String> = {
        let c = r.st.store.conn();
        let mut q = c.prepare("SELECT text FROM worker_instructions ORDER BY seq").unwrap();
        let rows = q.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert!(sent[0].starts_with("Go on with the fog.\n\nThe user picked the look \"Mist\".") && sent[0].contains("> keep the puddles"), "{sent:?}");
    assert_eq!(sent[1], "And be quick.", "once is enough");
    stop_and_wait(&r.st, &r.t.id).await;
}

/// Eleven hours of other work once waited for a rain task that waited for the user.
#[tokio::test]
async fn making_looks_holds_no_files() {
    let r = rig(asked());
    r.st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&r.t.id]).unwrap();
    let account = r.t.account_id.clone().unwrap();
    let other = r.st.store.create_configured_thread(&r.project.id, "Roof", "Roof", "codex", &account, None, "edit_in_worktree",
        "coordinator", "worker", &json!({"files": ["src/rain"]}), &json!({}), false, false).unwrap();
    assert_eq!(dispatch::hold(&r.st, &other).unwrap(), None);
    assert!(dispatch::writer_of(&r.st, &other, &["src/rain/a.rs".into()]).unwrap().is_none());

    r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap();
    assert_eq!(dispatch::hold(&r.st, &other).unwrap(), None);
    // From the pick on it writes them.
    let card = r.st.store.open_decisions().unwrap().pop().unwrap();
    r.st.store.answer_decision(&card.id, "Mist").unwrap();
    assert!(dispatch::hold(&r.st, &other).unwrap().is_some_and(|why| why.contains("file_conflict")));
    assert!(dispatch::writer_of(&r.st, &other, &["src/rain/a.rs".into()]).unwrap().is_some());
}

/// A worker that the user started in New thread has no task facts.
#[tokio::test]
async fn making_looks_holds_no_files_either_when_none_were_declared() {
    let r = rig(asked());
    let db = |sql: &str, id: &str| r.st.store.conn().execute(sql, [id]).unwrap();
    db("DELETE FROM orchestration_tasks WHERE id=?1", &r.t.id);
    db("UPDATE threads SET status='working' WHERE id=?1", &r.t.id);
    let account = r.t.account_id.clone().unwrap();
    let other = |files: serde_json::Value| r.st.store.create_configured_thread(&r.project.id, "Roof", "Roof", "codex", &account, None, "edit_in_worktree",
        "coordinator", "worker", &files, &json!({}), false, false).unwrap();
    let (named, bare) = (other(json!({"files": ["src/rain"]})), other(json!({})));
    let held = |t: &Thread| dispatch::hold(&r.st, t).unwrap().inspect(|why| eprintln!("T{} waits: {why}", t.number)).is_some();
    for t in [&named, &bare] {
        db("UPDATE threads SET status='idle' WHERE id=?1", &t.id);
    }
    assert!(!held(&named) && !held(&bare));
    // Nor does it wait for others.
    db("UPDATE threads SET status='working' WHERE id=?1", &named.id);
    db("UPDATE threads SET status='queued' WHERE id=?1", &r.t.id);
    assert!(!held(&r.t) && held(&bare));
    db("UPDATE threads SET status='idle' WHERE id=?1", &named.id);
    db("UPDATE threads SET status='working' WHERE id=?1", &r.t.id);

    r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap();
    let card = r.st.store.open_decisions().unwrap().pop().unwrap();
    r.st.store.answer_decision(&card.id, "Mist").unwrap();
    assert!(held(&named));
}

/// The demo has to stay apart on another computer too, and "can't tell" is no yes.
#[tokio::test]
async fn looks_from_another_computer_wait_until_council_can_read_its_branch() {
    let r = rig(asked());
    r.st.store.set_thread_worktree(&r.t.id, "@away:~/rain", Some("codex/rain"), Some("main")).unwrap();
    r.refused(Owner::Worker, "request_look_pick", r.three(), "couldn't read what this worker changed").await;
    assert!(r.st.store.open_decisions().unwrap().is_empty());
}

#[tokio::test]
async fn a_small_tweak_skips_the_looks_but_not_the_comparison() {
    let r = rig(json!({"words": ["make this button blue"], "tweak": "The user named the color."}));
    let brief = r.brief();
    assert!(brief.contains("The user named the color.") && brief.contains("before and after") && !brief.contains("Make at least"), "{brief}");
    assert_eq!(looks::signoff_held(&r.st, &r.t).unwrap(), None);
    assert!(looks::review_held(&r.st, &r.t).unwrap().is_some());
    r.add("final", PNG, "Button");
    assert_eq!(looks::review_held(&r.st, &r.t).unwrap(), None);
    let told = looks::review(&r.st, &r.t, false).unwrap();
    assert!(told.contains("> make this button blue") && !told.contains("The user picked"), "{told}");
}

/// Graphical workers that began before this finish the way they began.
#[tokio::test]
async fn older_graphical_work_goes_on_as_before() {
    let r = rig(asked());
    r.st.store.conn().execute("DELETE FROM worker_looks", []).unwrap();
    assert!(r.brief().contains("Concept first"));
    assert_eq!((looks::signoff_held(&r.st, &r.t).unwrap(), looks::review_held(&r.st, &r.t).unwrap()), (None, None));
    assert!(looks::review(&r.st, &r.t, true).unwrap().is_empty() && looks::summary(&r.st, &r.t).is_none());
    r.refused(Owner::Worker, "request_look_pick", r.three(), "Use request_visual_signoff").await;
}

/// Only a committed file can be opened by a reviewer in the cloud, and only from the commit that has it.
#[tokio::test]
async fn a_shared_picture_says_where_it_is_committed() {
    let r = rig(asked());
    // Only files under the home folder can be shared, and this fixture's data folder is beside it.
    let wt = r.st.paths.home.join("worker");
    fs::create_dir_all(&r.st.paths.home).unwrap();
    git::git(&r.wt(), &["worktree", "move", r.wt().to_str().unwrap(), wt.to_str().unwrap()]).unwrap();
    r.st.store.conn().execute("UPDATE threads SET worktree_path=?1 WHERE id=?2", [wt.to_str().unwrap(), &r.t.id]).unwrap();
    fs::create_dir_all(wt.join(".council/visuals")).unwrap();
    let file = wt.join(".council/visuals/mist.png");
    fs::write(&file, PNG).unwrap();
    let share = || async {
        let said = r.call(Owner::Worker, "share_media", json!({"path": file, "kind": "concept", "caption": "Mist"})).await.unwrap();
        let said: serde_json::Value = serde_json::from_str(&said).unwrap();
        r.st.store.visual(said["visual"].as_str().unwrap()).unwrap().source
    };
    assert_eq!(share().await, None);
    git::git(&wt, &["add", "."]).unwrap();
    git::git(&wt, &["commit", "-qm", "looks"]).unwrap();
    let head = git::git(&wt, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
    assert_eq!(share().await, Some(format!("{head}:.council/visuals/mist.png")));
    fs::write(&file, [PNG, b"2"].concat()).unwrap();
    assert_eq!(share().await, None, "another picture than the committed one");
}

/// A second graphical worker in the same project, asked for like this.
fn next(r: &Rig, title: &str, args: serde_json::Value) -> Thread {
    let asked = looks::request(&r.st, &r.project.id, &args).unwrap().unwrap();
    let t = r.st.store.create_configured_thread(&r.project.id, title, title, "codex", r.t.account_id.as_ref().unwrap(), None, "edit_in_worktree",
        "coordinator", "worker", &json!({"files": ["src/next"]}), &json!({}), false, false).unwrap();
    r.st.store.set_thread_visual(&t.id, true).unwrap();
    looks::enrol(&r.st.store, &t, Some(&asked), false).unwrap();
    r.st.store.thread(&t.id).unwrap()
}

#[tokio::test]
async fn another_complaint_on_a_picked_branch_needs_its_own_pick() {
    let r = rig(asked());
    r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap();
    r.answer("Mist").await;
    r.st.store.add_item(&r.seat.id, "user", "Justin", "Now the snow is ugly, flat grey dots", None, None, None).unwrap();
    let on = |words: serde_json::Value| json!({"visual": true, "start_from_branch": "codex/rain", "user_words": words});
    let snow = next(&r, "Snow", on(json!(["the snow is ugly, flat grey dots"])));
    assert!(looks::signoff_held(&r.st, &snow).unwrap().is_some() && !looks::brief(&r.st, &snow).contains("Mist"));
    // The same words go on with the same pick, whole, in part or left to the earlier worker.
    for words in [json!([COMPLAINT]), json!(["The rain looks awful."]), json!([])] {
        let t = next(&r, "Rain again", on(words));
        assert_eq!(looks::signoff_held(&r.st, &t).unwrap(), None);
        assert!(looks::brief(&r.st, &t).contains("extremely white") || looks::brief(&r.st, &t).contains("looks awful"));
    }
}

#[tokio::test]
async fn a_small_tweak_waits_for_no_card_of_an_earlier_worker() {
    for answer in [None, Some("None of these, just make it less bright")] {
        let r = rig(asked());
        r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap();
        if let Some(a) = answer {
            r.answer(a).await;
        }
        let t = next(&r, "Less bright", json!({"visual": true, "start_from_branch": "codex/rain", "small_tweak": "The user asked for no looks."}));
        assert_eq!(looks::signoff_held(&r.st, &t).unwrap(), None, "{answer:?}");
    }
}

/// Without a repository there is nothing to keep the demo apart from.
#[tokio::test]
async fn looks_can_be_picked_in_a_scratch_folder() {
    let mut r = rig(asked());
    r.t = next(&r, "Logo", json!({"visual": true, "user_words": [COMPLAINT]}));
    let dir = r.st.paths.data.join("scratch");
    fs::create_dir_all(&dir).unwrap();
    r.st.store.set_thread_worktree(&r.t.id, dir.to_str().unwrap(), None, None).unwrap();
    r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap();
}

#[tokio::test]
async fn a_cloud_worker_hears_with_the_pick_what_comes_after_it() {
    let r = rig(asked());
    r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap();
    let card = r.st.store.open_decisions().unwrap().pop().unwrap();
    r.st.store.answer_decision(&card.id, "Mist").unwrap();
    let said = || looks::untold(&r.st.store, &r.t.id).unwrap().unwrap().0;
    assert!(!said().contains("Measure what it costs"), "one on a computer has it in its brief");
    r.st.store.conn().execute("UPDATE threads SET cloud=1 WHERE id=?1", [&r.t.id]).unwrap();
    for part in ["picked the look \"Mist\"", "pictures are the goal", "how it was before", ".council/visuals/", "Measure what it costs", "Remove `.council/looks/`"] {
        assert!(said().contains(part), "{part}: {}", said());
    }
}

/// What the branch it started from already had isn't this worker's doing, but the rest is.
#[tokio::test]
async fn a_demo_from_another_branch_is_checked_against_that_branch() {
    let mut words = asked();
    words["source"] = json!("codex/earlier");
    let r = rig(words);
    let origin = r.st.paths.data.join("origin.git");
    git::git(&r.wt(), &["init", "--quiet", "--bare", origin.to_str().unwrap()]).unwrap();
    let run = |args: &[&str]| git::git(&r.wt(), args).unwrap();
    let commit = |file: &str| {
        fs::write(r.wt().join(file), "changed").unwrap();
        run(&["add", "-A"]);
        run(&["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-qm", file]);
    };
    run(&["config", "remote.origin.url", origin.to_str().unwrap()]);
    commit("earlier.txt");
    run(&["push", "-q", "origin", "HEAD:refs/heads/codex/earlier"]);
    commit("mine.txt");
    let e = format!("{:#}", r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap_err());
    assert!(e.contains("already changes mine.txt."), "{e}");
    run(&["reset", "-q", "--hard", "HEAD~1"]);
    r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap();
}

#[tokio::test]
async fn a_quote_survives_copying_but_is_no_fragment() {
    let r = rig(asked());
    r.st.store.add_item(&r.seat.id, "user", "Justin", "Make the lake nicer… and **less** blue — like glass", None, None, None).unwrap();
    r.st.store.add_item(&r.seat.id, "user", "Justin", "Ugly snow", None, None, None).unwrap();
    let ok = |q: &str| looks::quoted(&r.st.store, &r.project.id, &[q.into()]).is_ok();
    for q in ["make the lake nicer... and less blue - like glass", "Ugly snow", "less blue — like glass"] {
        assert!(ok(q), "{q}");
    }
    for q in ["lake", "nicer", "Make the lake blue"] {
        assert!(!ok(q), "{q}");
    }
}

/// Started from a branch while main changed another part of the same file: a clean merge of the two.
#[tokio::test]
async fn a_clean_merge_of_main_and_the_source_is_not_the_workers_change() {
    let mut words = asked();
    words["source"] = json!("codex/earlier");
    let r = rig(words);
    let origin = r.st.paths.data.join("origin.git");
    git::git(&r.wt(), &["init", "--quiet", "--bare", origin.to_str().unwrap()]).unwrap();
    let run = |args: &[&str]| git::git(&r.wt(), &[&["-c", "user.name=T", "-c", "user.email=t@example.com"], args].concat()).unwrap();
    run(&["config", "remote.origin.url", origin.to_str().unwrap()]);
    let lines = |a: &str, b: &str| fs::write(r.wt().join("rain.txt"), format!("{a}\n{}{b}\n", "x\n".repeat(20))).unwrap();
    // main has the file; the earlier branch changes its start, main then its end.
    run(&["checkout", "-q", "--detach"]);
    lines("a", "b"); run(&["add", "-A"]); run(&["commit", "-qm", "file"]);
    let start = run(&["rev-parse", "HEAD"]).trim().to_string();
    lines("source", "b"); run(&["commit", "-qam", "source"]);
    run(&["push", "-q", "origin", "HEAD:refs/heads/codex/earlier"]);
    let source = run(&["rev-parse", "HEAD"]).trim().to_string();
    run(&["reset", "-q", "--hard", &start]);
    lines("a", "main"); run(&["commit", "-qam", "main"]);
    let main = run(&["rev-parse", "HEAD"]).trim().to_string();
    git::git(&r._d.path().join("repo"), &["reset", "-q", "--hard", &main]).unwrap();
    run(&["checkout", "-q", "codex/rain"]);
    run(&["reset", "-q", "--hard", &main]);
    // What Council tells a cloud worker to do first.
    run(&["merge", "-q", "--squash", &source]); run(&["commit", "-qm", "take in"]);
    fs::create_dir_all(r.wt().join(".council/looks")).unwrap();
    fs::write(r.wt().join(".council/looks/a.html"), "demo").unwrap();
    run(&["add", "-A"]); run(&["commit", "-qm", "demo"]);
    let said = r.call(Owner::Worker, "request_look_pick", r.three()).await;
    assert!(said.is_ok());
}

/// The earlier worker pushed more after this one started.
#[tokio::test]
async fn the_source_moved_on_after_the_start() {
    let mut words = asked();
    words["source"] = json!("codex/earlier");
    let r = rig(words);
    let origin = r.st.paths.data.join("origin.git");
    git::git(&r.wt(), &["init", "--quiet", "--bare", origin.to_str().unwrap()]).unwrap();
    let run = |args: &[&str]| git::git(&r.wt(), &[&["-c", "user.name=T", "-c", "user.email=t@example.com"], args].concat()).unwrap();
    run(&["config", "remote.origin.url", origin.to_str().unwrap()]);
    fs::write(r.wt().join("rain.txt"), "one").unwrap();
    run(&["add", "-A"]); run(&["commit", "-qm", "one"]);
    fs::write(r.wt().join("rain.txt"), "two").unwrap();
    run(&["commit", "-qam", "two"]);
    run(&["push", "-q", "origin", "HEAD:refs/heads/codex/earlier"]);
    run(&["reset", "-q", "--hard", "HEAD~1"]);
    let said = r.call(Owner::Worker, "request_look_pick", r.three()).await;
    assert!(said.is_ok());
}

/// A card of the earlier worker that is still open is no round of this one's.
#[tokio::test]
async fn one_look_is_not_enough_beside_an_open_card() {
    let mut r = rig(asked());
    r.call(Owner::Worker, "request_look_pick", r.three()).await.unwrap();
    r.t = next(&r, "Again", json!({"visual": true, "start_from_branch": "codex/rain"}));
    let one = json!({"question": "This?", "looks": [r.look("Only one")]});
    let said = r.call(Owner::Worker, "request_look_pick", one).await;
    assert!(format!("{said:?}").contains("Show 3 to 4 looks"));
}
