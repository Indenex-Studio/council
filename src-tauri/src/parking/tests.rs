use super::*;
use crate::backends::{turn::tests::fake_cli, BackendKind};
use crate::store::{now_ms, NewMessage, NewParked, ProjectInput, Store, LEGACY, MISSED};
use rusqlite::params;
use serde_json::{json, Value};

const HOUR: i64 = 3_600_000;

struct Fx {
    tmp: tempfile::TempDir,
    st: Arc<AppState>,
    p: String,
    /// The project chat.
    c: String,
}

fn project(st: &AppState, name: &str) -> (String, String) {
    let a = st.store.accounts().unwrap()[0].id.clone();
    let p = st.store.create_project(&ProjectInput { name: name.into(), short: name.to_lowercase(), coordinator_account_id: Some(a.clone()), ..Default::default() }).unwrap().id;
    let c = st.store.create_thread_kind(&p, "Coordinator", "chat", "claude", &a, None, "read_only", "user", "coordinator").unwrap().id;
    st.store.set_thread_status(&c, "idle", None).unwrap();
    (p, c)
}

/// The model is a script: it keeps each prompt and prints the answer the test wrote.
fn fx() -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path().display().to_string();
    let paths = crate::paths::Paths::under(tmp.path());
    paths.ensure().unwrap();
    let cli = fake_cli(tmp.path(), "claude", &format!("cat > '{d}/prompt'; echo x >> '{d}/calls'\nwhile [ -e '{d}/hold' ]; do sleep 0.02; done\nif grep -q 'things that were overlooked' '{d}/prompt'; then cat '{d}/review'; else cat '{d}/ideas'; fi"));
    let s = crate::settings::Settings { claude_path: cli.display().to_string(), ..Default::default() };
    let st = Arc::new(AppState::new(paths, Store::in_memory().unwrap(), s));
    st.store.add_account(BackendKind::Claude, "Claude", None).unwrap();
    let (p, c) = project(&st, "Hearthwood");
    let f = Fx { tmp, st, p, c };
    f.answer("ideas", json!({}));
    f.answer("review", json!({}));
    // Another test may have forked while the script was being written, and still hold it open.
    while std::process::Command::new(&cli).stdin(std::process::Stdio::null()).output().is_err_and(|e| e.kind() == std::io::ErrorKind::ExecutableFileBusy) {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::fs::remove_file(f.tmp.path().join("calls")).unwrap();
    f
}

impl Fx {
    fn answer(&self, which: &str, v: Value) {
        let sample = std::fs::read_to_string(format!("{}/../docs/samples/claude-chat.jsonl", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let text = serde_json::to_string(&v.to_string()).unwrap();
        std::fs::write(self.tmp.path().join(which), sample.replace("\"pong\"", &text)).unwrap();
    }
    fn calls(&self) -> usize {
        std::fs::read_to_string(self.tmp.path().join("calls")).unwrap_or_default().lines().count()
    }
    fn age(&self, id: &str, hours: i64) {
        for t in ["thread_items", "messages"] {
            self.st.store.conn().execute(&format!("UPDATE {t} SET created_at = ?1 WHERE id = ?2"), params![now_ms() - hours * HOUR, id]).unwrap();
        }
    }
    /// Typed by the user in a message box of `project`.
    fn typed(&self, project: &str, thread: &str, text: &str, hours: i64) -> String {
        let send = uuid::Uuid::new_v4();
        self.st.store.record_human_send(&send.to_string(), project).unwrap();
        let id = self.st.store.add_item(thread, "user", "You", text, None, Some("sent"), Some(&format!("send-{send}"))).unwrap().id;
        self.age(&id, hours);
        id
    }
    fn user(&self, text: &str, hours: i64) -> String {
        self.typed(&self.p, &self.c, text, hours)
    }
    fn says(&self, text: &str, hours: i64) -> String {
        let id = self.st.store.add_item(&self.c, "assistant", "Coordinator", text, None, None, None).unwrap().id;
        self.age(&id, hours);
        id
    }
    fn cards(&self) -> Vec<crate::store::Parked> {
        self.st.store.parked(&self.p).unwrap()
    }
    /// As when a scan was cut off before it saved its place.
    fn reread(&self, id: &str) {
        self.st.store.set_park_scan(&scan_key("ideas", &self.p, id), 0).unwrap();
    }
    fn prompt(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("prompt")).unwrap_or_default()
    }
    async fn look(&self) -> usize {
        scan(&self.st, Some(&self.p), "thread", &self.c, For::Parking).await.unwrap().1
    }
    async fn look_in(&self, kind: &str, id: &str) -> usize {
        scan(&self.st, Some(&self.p), kind, id, For::Parking).await.unwrap().1
    }
}

fn idea(source: usize, title: &str, quote: &str) -> Value {
    json!({"ideas": [{"source": source, "title": title, "detail": "d", "quote": quote}]})
}
fn overlooked(source: usize, moved_on: usize, title: &str, quote: &str) -> Value {
    json!({"missed": [{"source": source, "title": title, "detail": "Nobody came back to it.", "quote": quote, "moved_on": moved_on, "certain": true}]})
}

const LONG: &str = "Done. The lamps now cast shadows, and the frame time stays under four milliseconds on the laptop. I also cleaned up the light culling code.";

#[test]
fn parses_fenced_json() {
    let v = parse("Here you go:\n```json\n{\"topics\": [{\"title\": \"Loot rarity rolls\", \"category\": \"Economy\", \"tags\": [\"loot\"], \"quote\": \"how should loot\"}], \"ideas\": [{\"title\": \"Day/night cycle\", \"detail\": \"later\", \"quote\": \"maybe a day night\"}]}\n```").unwrap();
    assert_eq!((v.topics.len(), v.ideas[0].title.as_str(), v.ideas[0].source), (1, "Day/night cycle", 0));
    let only = parse("{\"topics\": []}").unwrap();
    assert!(only.topics.is_empty() && only.ideas.is_empty());
    assert!(parse("nothing").is_none());
}

#[tokio::test]
async fn the_users_own_idea_is_mine_and_a_second_scan_adds_nothing() {
    let f = fx();
    let said = f.user("Fix the lamps. Later we should add a fishing minigame by the river.", 0);
    f.says(LONG, 0);
    f.answer("ideas", idea(1, "Fishing minigame", "we should add a fishing minigame"));
    assert_eq!(f.look().await, 1);
    let card = f.cards().remove(0);
    assert_eq!((card.category.as_deref(), card.source_kind.as_deref(), card.source_id.as_deref(), card.source_item.as_deref()), (Some(MINE), Some("thread"), Some(f.c.as_str()), Some(said.as_str())));
    assert_eq!(serde_json::to_value(&card).unwrap()["category"], "mine");
    // A scan cut off before it saved its place reads the message again, and the model words it anew.
    f.reread(&f.c);
    f.answer("ideas", idea(1, "Catching fish at the river", "add a fishing minigame by the river"));
    assert_eq!(f.look().await, 0);
    // Deleted by the user: gone for good, as far as Council is concerned.
    f.st.store.delete_parked(&card.id).unwrap();
    f.reread(&f.c);
    assert_eq!(f.look().await, 0);
    assert!(f.cards().is_empty());
}

#[tokio::test]
async fn stored_as_user_is_not_enough() {
    let f = fx();
    // A worker's brief, the coordinator's message, Council's own prompt, a button's ready-made text.
    let w = f.st.store.create_thread(&f.p, "Lamps", "task", "claude", "a", None, "read_only", "coordinator").unwrap().id;
    let words = "Fix the lamps. Later we should add a fishing minigame by the river, once the lamps, the shadows and the culling are all done and measured.";
    for (label, ref_) in [("Coordinator", None), ("Coordinator", Some("send-a")), ("Council", Some("send-b")), ("You", Some("send-c")), ("You", None)] {
        f.st.store.add_item(&w, "user", label, words, None, Some("sent"), ref_).unwrap();
    }
    f.st.store.add_item(&w, "assistant", "Worker", "TODO: later we should add a fishing minigame", None, None, None).unwrap();
    for n in 1..=6 {
        f.answer("ideas", idea(n, "Fishing minigame", "we should add a fishing minigame"));
        f.reread(&w);
        assert_eq!(f.look_in("thread", &w).await, 0);
    }
    assert_eq!(f.calls(), 0, "nothing the user typed, so no model call either");

    // With one real message in the scan, the others still can't be a source, nor can a wrong quote.
    let real = f.typed(&f.p, &w, "How is it going with the lamps, are they done?", 0);
    for (n, q) in [(1, "we should add a fishing minigame"), (6, "we should add a fishing minigame"), (7, "we should add a fishing minigame"), (0, "going with the lamps"), (99, "going with the lamps")] {
        f.answer("ideas", idea(n, "Fishing minigame", q));
        f.reread(&w);
        assert_eq!(f.look_in("thread", &w).await, 0, "{n} {q}");
    }
    assert!(f.calls() > 0 && f.cards().is_empty());
    assert!(f.st.store.human_items(&f.p, "thread", &w).unwrap().contains(&real));
}

#[tokio::test]
async fn pasting_an_assistants_words_back_is_not_proposing_them() {
    let f = fx();
    f.says(&format!("{LONG} We could add a fishing minigame by the river."), 1);
    f.user("We could add a fishing minigame by the river. What did you mean with that?", 0);
    f.answer("ideas", idea(2, "Fishing minigame", "add a fishing minigame by the river"));
    assert_eq!(f.look().await, 0);
}

#[tokio::test]
async fn cards_never_cross_projects() {
    let f = fx();
    let (other, oc) = project(&f.st, "Other");
    let theirs = f.typed(&other, &oc, "Later we should add a fishing minigame by the river.", 0);
    let propose = |project: &str, source: &str| f.st.store.add_proposed(&Proposal {
        project_id: project, title: "Fishing", detail: "", category: MINE, kind: "thread", source_id: source, item: &theirs,
        said: Said::ByUser, quote: "add a fishing minigame", by_label: "x", seen: None,
    });
    assert!(propose(&f.p, &oc).is_err() && propose(&f.p, &f.c).is_err());
    assert!(propose(&other, &oc).unwrap().is_some());
    f.answer("ideas", idea(1, "Fishing", "add a fishing minigame"));
    assert_eq!(f.look_in("thread", &oc).await, 0);
    let s = &f.st.store;
    let save = |project: &str, kind, source, item| s.add_parked(NewParked { project_id: project, title: "Saved", source_kind: kind, source_id: source, source_item: item, ..Default::default() });
    assert!(save(&f.p, Some("thread"), Some(&oc), None).is_err());
    assert!(save(&f.p, Some("thread"), Some(&f.c), Some(&theirs)).is_err());
    assert!(save(&other, Some("thread"), Some(&oc), Some("gone")).is_err(), "no such message");
    assert!(save(&other, Some("chat"), Some(&oc), Some(&theirs)).is_err(), "wrong kind");
    assert!(save(&other, None, None, Some(&theirs)).is_err() && save(&other, None, Some(&oc), None).is_err());
    assert!(save(&other, Some("thread"), Some(&oc), Some(&theirs)).unwrap().is_some());

    // A group chat that moved to this project brings along what was said for the other one.
    let g = s.create_chat("group", "Talk").unwrap().id;
    s.set_chat_project(&g, &other).unwrap();
    let send = uuid::Uuid::new_v4().to_string();
    s.record_human_send(&send, &other).unwrap();
    let attempt = crate::outgoing::Attempt::begin(Some(&send)).unwrap();
    s.post_group_once(&attempt, &s.chat(&g).unwrap(), "You", &format!("Later we should add a fishing minigame. {LONG}"), &[]).unwrap();
    assert_eq!(s.human_items(&other, "chat", &g).unwrap().len(), 1);
    s.set_chat_project(&g, &f.p).unwrap();
    assert!(s.human_items(&f.p, "chat", &g).unwrap().is_empty());
    assert_eq!(f.look_in("chat", &g).await, 0);
    assert!(f.cards().is_empty());
}

#[tokio::test]
async fn park_idea_needs_the_users_words() {
    let f = fx();
    f.user("Not now, but I want a photo mode at some point. And maybe a map editor for players.", 1);
    f.says("Sure. We could add a replay system too.", 1);
    let park = |title: &str, quote: &str| park_said(&f.st, &f.p, &f.c, title, "", quote, "Coordinator");
    assert!(park("Replay system", "add a replay system").unwrap_err().to_string().contains("Not parked"));
    assert!(park("Photo mode", "").is_err());
    let card = park("Photo mode", "I want a photo mode").unwrap().unwrap();
    assert_eq!((card.category.as_deref(), card.by_label.as_str()), (Some(MINE), "Coordinator"));
    assert!(card.source_item.is_some());
    assert!(park("Map editor", "a map editor for players").unwrap().is_some(), "two ideas in one message");
    assert!(park("photo mode!", "I want a photo mode").unwrap().is_none());
}

#[test]
fn saving_by_hand_works_for_any_message_and_brings_a_hidden_card_back() {
    let f = fx();
    let item = f.says("We could add a replay system.", 0);
    let new = |title| NewParked { project_id: &f.p, title, source_kind: Some("thread"), source_id: Some(&f.c), source_item: Some(&item), by_label: "Justin", ..Default::default() };
    let c = f.st.store.add_parked(new("Replay system")).unwrap().unwrap();
    assert_eq!((c.category.as_deref(), c.source_item.as_deref()), (Some(MINE), Some(item.as_str())));
    f.st.store.conn().execute("UPDATE parked SET category = 'legacy', status = 'next'", []).unwrap();
    assert!(f.st.store.add_parked(new("Replay system")).unwrap().is_none());
    let c = f.cards().remove(0);
    assert_eq!((c.category.as_deref(), c.status.as_str()), (Some(MINE), "next"));
}

/// Asked long ago, then the talk went elsewhere. Lines: 1 ask, 2 reply, 3 other subject, 4 reply.
fn neglected(f: &Fx) -> String {
    let id = f.user("Please check why the savegame loses the quest log.", 50);
    f.says("First the lamps.", 49);
    f.user("The lamps look great now, make the shadows softer.", 30);
    f.says(LONG, 29);
    id
}
const ASK: &str = "check why the savegame loses the quest log";

#[tokio::test]
async fn an_overlooked_request_is_kept_apart_and_a_later_reply_settles_it() {
    let f = fx();
    let ask = neglected(&f);
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    assert_eq!(f.look().await, 1);
    let card = f.cards().remove(0);
    assert_eq!((card.category.as_deref(), card.source_item.as_deref()), (Some(MISSED), Some(ask.as_str())));
    assert!(card.detail.contains(ASK));
    let calls = f.calls();
    assert_eq!(f.look().await, 0, "found once");
    assert_eq!(f.calls(), calls, "and nothing left to ask about");

    // The answer comes after both cursors passed the request, in the same day and minute.
    f.says("The savegame keeps the quest log now, it was a missing field.", 0);
    f.answer("review", json!({"resolved": [{"card": 1, "line": 1, "quote": ASK}]}));
    f.look().await;
    assert_eq!(f.cards()[0].status, "parked", "the request doesn't settle itself");
    f.says("Anything else?", 0);
    f.answer("review", json!({"resolved": [{"card": 1, "line": 5, "quote": "The savegame keeps the quest log now"}]}));
    f.look().await;
    assert_eq!((f.cards()[0].status.as_str(), f.cards().len()), ("done", 1));
}

#[tokio::test]
async fn what_the_user_decided_about_a_card_stays() {
    let f = fx();
    neglected(&f);
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    f.look().await;
    let c = f.cards().remove(0);
    f.st.store.conn().execute("UPDATE parked SET created_at = created_at - 10000", []).unwrap();
    f.st.store.update_parked(&c.id, &c.title, &c.detail, "parked").unwrap();
    let seen = f.st.store.seen("thread", vec![f.c.clone()]).unwrap();
    assert!(!f.st.store.settle_missed(&f.p, &c.id, &seen).unwrap(), "touched");
    f.st.store.update_parked(&c.id, &c.title, &c.detail, "dropped").unwrap();
    f.answer("review", overlooked(1, 3, "Other words entirely", ASK));
    assert_eq!(f.look().await, 0);
    assert_eq!(f.cards()[0].status, "dropped");
    f.st.store.delete_parked(&c.id).unwrap();
    assert_eq!(f.look().await, 0);
    assert!(f.cards().is_empty());
}

#[tokio::test]
async fn an_interrupted_conversation_is_not_an_overlooked_one() {
    let f = fx();
    f.user("Please check why the savegame loses the quest log.", 50);
    f.st.store.set_thread_status(&f.c, "stopped", None).unwrap();
    f.answer("review", overlooked(1, 1, "Quest log", ASK));
    assert_eq!((f.look().await, f.calls()), (0, 0), "cut off, and nothing said since");
    // The user went on with something else. Only once that was answered can it count.
    f.user("The lamps look great now, make the shadows softer.", 30);
    f.answer("review", overlooked(1, 2, "Quest log", ASK));
    assert_eq!(f.look().await, 0);
    f.says(LONG, 29);
    assert_eq!(f.look().await, 1);
}

#[tokio::test]
async fn nothing_is_overlooked_while_it_is_young_busy_or_taken_care_of() {
    let ask = || overlooked(1, 3, "Quest log lost in savegame", ASK);
    let try_ = |change: fn(&Fx)| async move {
        let f = fx();
        neglected(&f);
        change(&f);
        f.answer("review", ask());
        f.look().await
    };
    assert_eq!(try_(|_| {}).await, 1, "the control");
    assert_eq!(try_(|f| { f.st.store.conn().execute("UPDATE thread_items SET created_at = ?1", [now_ms() - 5 * HOUR]).unwrap(); }).await, 0, "young");
    for s in ["working", "waiting_for_you", "queued", "usage_limit", "failed"] {
        let f = fx();
        neglected(&f);
        f.st.store.set_thread_status(&f.c, s, None).unwrap();
        f.answer("review", ask());
        assert_eq!(f.look().await, 0, "{s}");
    }
    assert_eq!(try_(|f| { f.st.store.add_item(&f.c, "approval", "Bash", "x", None, Some("open"), None).unwrap(); }).await, 0, "waiting");
    assert_eq!(try_(|f| { f.st.store.add_item(&f.c, "user", "You", "x", None, Some("sending"), None).unwrap(); }).await, 0, "half sent");
    assert_eq!(try_(|f| { f.st.store.create_thread(&f.p, "Savegame drops the quest log", "t", "claude", "a", None, "read_only", "coordinator").unwrap(); }).await, 0, "a worker has it");
    assert_eq!(try_(|f| { f.st.store.add_followup(&f.p, now_ms() + HOUR, "check the quest log in the savegame").unwrap(); }).await, 0, "scheduled");
    assert_eq!(try_(|f| { f.st.store.add_decision(&f.p, &f.c, "Coordinator", "Should the savegame keep the whole quest log?", &[], None).unwrap(); }).await, 0, "asked back");
    assert_eq!(try_(|f| { f.st.store.add_parked(NewParked { project_id: &f.p, title: "Savegame and quest log", by_label: "You", ..Default::default() }).unwrap(); }).await, 0, "on the board");
}

#[tokio::test]
async fn a_finding_that_does_not_hold_up_is_dropped() {
    let f = fx();
    neglected(&f);
    let mut unsure = overlooked(1, 3, "Quest log", ASK);
    unsure["missed"][0]["certain"] = json!(false);
    for bad in [unsure, overlooked(1, 3, "Quest log", "rewrite the savegame format"), overlooked(1, 1, "Quest log", ASK), overlooked(1, 4, "Quest log", ASK), overlooked(1, 0, "Quest log", ASK), overlooked(2, 3, "Lamps", "First the lamps"), overlooked(3, 3, "Shadows", "make the shadows softer"), overlooked(0, 3, "x", ASK)] {
        f.answer("review", bad.clone());
        assert_eq!(f.look().await, 0, "{bad}");
    }
    // Something was said while the model was reading.
    let now = now_ms();
    let r = missed::prepare(&f.st, &f.p, "thread", &f.c, now).await.unwrap().unwrap();
    f.says("About the savegame: fixed.", 0);
    let a = serde_json::from_value(overlooked(1, 3, "Quest log", ASK)).unwrap();
    assert_eq!(missed::apply(&f.st, &f.p, "thread", &f.c, &r, a, now).await.unwrap(), None);
}

#[tokio::test]
async fn a_promise_counts_only_when_it_was_made_to_the_user() {
    let f = fx();
    let early = f.says("I'll look into the savegame bug afterwards.", 60);
    f.user("How are the lamps?", 50);
    let promise = f.says("Nearly done. I'll look into the savegame bug afterwards.", 49);
    f.user("Make the shadows softer please.", 30);
    f.says(LONG, 29);
    f.answer("review", overlooked(1, 4, "Savegame bug", "I'll look into the savegame bug"));
    assert_eq!(f.look().await, 0, "nobody was there yet: {early}");
    f.answer("review", overlooked(3, 4, "Savegame bug", "I'll look into the savegame bug"));
    assert_eq!(f.look().await, 1);
    assert_eq!(f.cards()[0].source_item.as_deref(), Some(promise.as_str()));

    // The same words between a worker and the user are the worker's own to-do.
    let w = f.st.store.create_thread(&f.p, "Lamps", "t", "claude", "a", None, "read_only", "user").unwrap().id;
    f.st.store.set_thread_status(&w, "idle", None).unwrap();
    assert!(missed::prepare(&f.st, &f.p, "thread", &w, now_ms()).await.unwrap().is_none());
}

#[tokio::test]
async fn group_chats_are_read_for_ideas_and_indexing_stays_separate() {
    let f = fx();
    let s = &f.st.store;
    let g = s.create_chat("group", "Talk").unwrap().id;
    s.set_chat_project(&g, &f.p).unwrap();
    // Copied in from the project chat: the original is the source, not the copy.
    s.add_message(NewMessage { chat_id: &g, seat_id: None, speaker: "user", label: "You", text: &format!("Later we should add a fishing minigame. {LONG}"), status: "done", exchange: 0 }).unwrap();
    f.answer("ideas", json!({"topics": [{"title": "Lamp shadows", "category": "Art", "tags": ["lamps"], "quote": "The lamps now cast shadows"}], "ideas": [{"source": 1, "title": "Fishing", "quote": "add a fishing minigame"}]}));
    assert_eq!(scan(&f.st, Some(&f.p), "chat", &g, For::Index).await.unwrap(), (1, 0));
    assert!(s.park_scan(&g).unwrap().is_some() && s.park_scan(&scan_key("ideas", &f.p, &g)).unwrap().is_none(), "indexing leaves the ideas for later");
    let send = uuid::Uuid::new_v4().to_string();
    s.record_human_send(&send, &f.p).unwrap();
    let attempt = crate::outgoing::Attempt::begin(Some(&send)).unwrap();
    s.post_group_once(&attempt, &s.chat(&g).unwrap(), "You", "Some day I want a map editor for players.", &[]).unwrap();
    f.answer("ideas", json!({"topics": [{"title": "Never asked for", "quote": "x"}], "ideas": [{"source": 1, "title": "Fishing", "quote": "add a fishing minigame"}, {"source": 2, "title": "Map editor", "quote": "I want a map editor"}]}));
    assert_eq!(scan(&f.st, Some(&f.p), "chat", &g, For::Parking).await.unwrap(), (0, 1));
    assert_eq!((f.cards()[0].title.as_str(), f.cards()[0].source_kind.as_deref()), ("Map editor", Some("chat")));
}

#[test]
fn older_boards_keep_every_card_and_get_a_careful_category() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("old.sqlite");
    drop(Store::open(&path).unwrap());
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch("ALTER TABLE parked DROP COLUMN category; ALTER TABLE parked DROP COLUMN evidence;
        ALTER TABLE parked DROP COLUMN origin_title; ALTER TABLE parked DROP COLUMN send;
        DROP TRIGGER message_project; DROP TABLE message_projects; DROP TABLE human_sends; DROP TABLE park_deleted;
        INSERT INTO projects(id, name, created_at) VALUES('p', 'P', 1);
        INSERT INTO threads(id, project_id, title, task, backend, profile, status, created_by) VALUES('t', 'p', 'T', 't', 'claude', 'read_only', 'idle', 'user');
        INSERT INTO park_scans VALUES('t', 7, 8);").unwrap();
    let labels = [("Justin", MINE), ("Caught automatically", LEGACY), ("Coordinator", LEGACY), ("Reviewer", LEGACY), ("Worker", LEGACY), ("Thread 12: Fix: lamps", LEGACY), ("", LEGACY)];
    for (n, (label, _)) in labels.iter().enumerate() {
        c.execute("INSERT INTO parked(id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, dedupe, created_at, updated_at)
            VALUES(?1, 'p', ?1, 'd', 'next', 'thread', 't', 'i', ?2, ?1, 1, 2)", params![format!("c{n}"), label]).unwrap();
    }
    drop(c);
    for round in 0..2 {
        let s = Store::open(&path).unwrap();
        for (n, (label, want)) in labels.iter().enumerate() {
            let p = s.parked_one(&format!("c{n}")).unwrap();
            assert_eq!(p.category.as_deref(), Some(*want), "{label}");
            assert_eq!((p.status.as_str(), p.source_item.as_deref(), p.updated_at, p.by_label.as_str()), ("next", Some("i"), 2, *label));
        }
        assert_eq!(s.park_scan("ideas:p:t").unwrap(), Some((7, 8)));
        // A category this version doesn't know is left as it is.
        if round == 0 {
            s.conn().execute("INSERT INTO parked(id, project_id, title, category, created_at, updated_at) VALUES('new', 'p', 'n', 'later', 1, 1)", []).unwrap();
        } else {
            assert_eq!(s.parked_one("new").unwrap().category.as_deref(), Some("later"));
        }
    }
}

#[tokio::test]
async fn a_dismissed_idea_stays_away_under_any_title_and_its_neighbour_does_not() {
    for delete in [true, false] {
        let f = fx();
        f.user("Later we should add a fishing minigame by the river. I also want a map editor for players.", 0);
        f.says(LONG, 0);
        f.answer("ideas", idea(1, "Fishing minigame", "add a fishing minigame by the river"));
        assert_eq!(f.look().await, 1);
        let c = f.cards().remove(0);
        // Renamed first, so its title is no help.
        f.st.store.update_parked(&c.id, "Angling", "", "dropped").unwrap();
        if delete {
            f.st.store.delete_parked(&c.id).unwrap();
        }
        let again = || f.reread(&f.c);
        again();
        f.answer("ideas", json!({"ideas": [
            {"source": 1, "title": "River minigames", "quote": "we should add a fishing minigame"},
            {"source": 1, "title": "Map editor", "quote": "I also want a map editor for players"},
        ]}));
        assert_eq!(f.look().await, 1);
        assert!(park_said(&f.st, &f.p, &f.c, "Catching fish", "", "a fishing minigame by the river", "Coordinator").unwrap().is_none());
        let on: Vec<_> = f.cards().into_iter().filter(|c| c.status == "parked").map(|c| c.title).collect();
        assert_eq!(on, ["Map editor"]);
    }
}

#[tokio::test]
async fn the_card_has_to_be_about_what_the_user_said() {
    let f = fx();
    f.user("How is it going with the lamps? You wrote \"add a fishing minigame\", what is that?", 0);
    f.says(LONG, 0);
    for (title, quote) in [("Fishing minigame", "going with the lamps"), ("Fishing minigame", "add a fishing minigame"), ("Rework the economy", "How is it going with the lamps")] {
        f.reread(&f.c);
        f.answer("ideas", idea(1, title, quote));
        assert_eq!(f.look().await, 0, "{title}: {quote}");
        assert!(park_said(&f.st, &f.p, &f.c, title, "", quote, "Coordinator").is_err(), "{title}: {quote}");
    }
}

#[test]
fn a_save_is_never_lost_to_another_card_with_its_title() {
    let f = fx();
    let (a, b) = (f.says("Yes. We could add a replay system.", 0), f.says("Yes. We could add a photo mode.", 0));
    let save = |item: Option<&str>, detail: &str| f.st.store.add_parked(NewParked { project_id: &f.p, title: "Yes", detail, source_kind: item.map(|_| "thread"), source_id: item.map(|_| f.c.as_str()), source_item: item, by_label: "Justin" }).unwrap();
    let first = save(Some(&a), "replay").unwrap();
    assert_eq!(save(Some(&b), "photo").unwrap().source_item.as_deref(), Some(b.as_str()));
    assert!(save(None, "something of its own").is_some());
    assert!(save(Some(&a), "replay").is_none() && save(Some(&b), "photo").is_none() && save(None, "something of its own").is_none());
    assert_eq!(f.cards().len(), 3);
    // Titling them, or renaming one to the other's title, works too.
    for c in f.cards() {
        assert_eq!(f.st.store.update_parked(&c.id, "Same title", &c.detail, &c.status).unwrap().title, "Same title");
    }
    // Saving a dropped card again takes it back.
    f.st.store.update_parked(&first.id, "Yes", "replay", "dropped").unwrap();
    assert_eq!(save(Some(&a), "replay").map(|c| (c.id, c.status)), Some((first.id, "parked".into())));
}

/// A group chat of the project, with a request that was gone past.
fn group(f: &Fx, project: &str) -> String {
    let s = &f.st.store;
    let g = s.create_chat("group", "Talk").unwrap().id;
    s.set_chat_project(&g, project).unwrap();
    g
}
impl Fx {
    fn post(&self, project: &str, chat: &str, text: &str, hours: i64) {
        let send = uuid::Uuid::new_v4().to_string();
        self.st.store.record_human_send(&send, project).unwrap();
        let attempt = crate::outgoing::Attempt::begin(Some(&send)).unwrap();
        self.st.store.post_group_once(&attempt, &self.st.store.chat(chat).unwrap(), "You", text, &[]).unwrap();
        self.age(&attempt.id, hours);
    }
    fn seat(&self, chat: &str, speaker: &str, text: &str, hours: i64) -> String {
        let a = self.st.store.accounts().unwrap()[0].id.clone();
        let seat = match self.st.store.seats(chat).unwrap().into_iter().next() {
            Some(s) => s.id,
            None => self.st.store.add_seat(chat, &a, "claude", "Claude", "group").unwrap().id,
        };
        let id = self.st.store.add_message(NewMessage { chat_id: chat, seat_id: Some(&seat), speaker, label: "Claude", text, status: "done", exchange: 0 }).unwrap().id;
        self.age(&id, hours);
        id
    }
    /// What a turn's end does, without waiting for the trigger.
    async fn turn(&self, kind: &str, id: &str) -> usize {
        scan(&self.st, Some(&self.p), kind, id, For::Turn).await.unwrap().1
    }
}

#[tokio::test]
async fn a_promise_made_for_another_project_stays_there() {
    let f = fx();
    let (other, _) = project(&f.st, "Other");
    let g = group(&f, &other);
    f.post(&other, &g, "How are the lamps?", 60);
    let old = f.seat(&g, "seat", "Nearly done. I'll look into the savegame bug afterwards.", 59);
    f.st.store.set_chat_project(&g, &f.p).unwrap();
    f.post(&f.p, &g, "Make the shadows softer please.", 40);
    f.seat(&g, "seat", LONG, 39);
    f.post(&f.p, &g, "And the grass?", 30);
    f.seat(&g, "seat", "Done too.", 29);
    f.answer("review", overlooked(2, 3, "Savegame bug", "I'll look into the savegame bug"));
    assert_eq!(f.look_in("chat", &g).await, 0);
    let asked = std::fs::read_to_string(f.tmp.path().join("prompt")).unwrap();
    assert!(!asked.contains("savegame") && !asked.contains("How are the lamps"), "nor does the model see it: {asked}");
    let p = Proposal { project_id: &f.p, title: "Savegame bug", detail: "", category: MISSED, kind: "chat", source_id: &g, item: &old, said: Said::ToUser, quote: "I'll look into the savegame bug", by_label: "x", seen: None };
    assert!(f.st.store.add_proposed(&p).is_err());
    f.st.store.set_chat_project(&g, &other).unwrap();
    assert!(f.st.store.add_proposed(&Proposal { project_id: &other, ..p }).unwrap().is_some(), "it still counts there");
}

#[tokio::test]
async fn a_reply_settles_a_finding_within_every_cooldown() {
    let f = fx();
    neglected(&f);
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    assert_eq!(f.turn("thread", &f.c).await, 1, "by itself");
    let calls = f.calls();
    assert_eq!((f.turn("thread", &f.c).await, f.calls()), (0, calls), "nothing new, nothing asked");
    f.says("The savegame keeps the quest log now.", 0);
    // The model fails once. The reply still counts as unread.
    std::fs::write(f.tmp.path().join("review"), "").unwrap();
    f.turn("thread", &f.c).await;
    assert_eq!(f.cards()[0].status, "parked");
    f.answer("review", json!({"resolved": [{"card": 1, "line": 5, "quote": "keeps the quest log now"}]}));
    f.turn("thread", &f.c).await;
    assert_eq!(f.cards()[0].status, "done");
}

#[tokio::test]
async fn a_reply_that_came_while_a_scan_was_reading_is_not_lost() {
    let f = fx();
    neglected(&f);
    let now = now_ms();
    let r = missed::prepare(&f.st, &f.p, "thread", &f.c, now).await.unwrap().unwrap();
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    f.look().await;
    // A scan from before the reply can neither add nor settle, and leaves no mark that it looked.
    let reply = f.says("The savegame keeps the quest log now.", 0);
    f.st.store.conn().execute("UPDATE thread_items SET created_at = created_at - 60000 WHERE id = ?1", [&reply]).unwrap();
    let a = serde_json::from_value(json!({"resolved": [{"card": 1, "line": 4, "quote": "The lamps now cast shadows"}]})).unwrap();
    assert_eq!(missed::apply(&f.st, &f.p, "thread", &f.c, &r, a, now).await.unwrap(), None);
    assert_eq!(f.cards()[0].status, "parked");
    // Its time is before the card's. It was still never read.
    f.answer("review", json!({"resolved": [{"card": 1, "line": 5, "quote": "keeps the quest log now"}]}));
    f.turn("thread", &f.c).await;
    assert_eq!(f.cards()[0].status, "done");
}

#[tokio::test]
async fn what_the_user_tells_only_the_second_seat_counts() {
    let f = fx();
    neglected(&f);
    let a = f.st.store.accounts().unwrap()[0].id.clone();
    let second = f.st.store.create_thread_kind(&f.p, "Reviewer", "chat", "claude", &a, None, "read_only", "user", "reviewer").unwrap().id;
    f.st.store.set_thread_status(&second, "idle", None).unwrap();
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    assert_eq!(f.look().await, 1);
    f.typed(&f.p, &second, "@reviewer never mind the quest log, I fixed it myself", 0);
    f.answer("review", json!({"resolved": [{"card": 1, "line": 5, "quote": "never mind the quest log"}]}));
    trigger_review(&f.st, &f.p, "thread", &f.c);
    // Other tests' scans take turns with this one.
    for _ in 0..1200 {
        if f.cards()[0].status == "done" { break }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(f.cards()[0].status, "done");
}

#[tokio::test]
async fn a_generated_summary_neither_answers_nor_gets_in_the_way() {
    let f = fx();
    let g = group(&f, &f.p);
    f.post(&f.p, &g, "Please check why the savegame loses the quest log.", 50);
    f.seat(&g, "seat", "First the lamps.", 49);
    f.post(&f.p, &g, "Make the shadows softer.", 30);
    f.seat(&g, "summary", "They talked about shadows. I'll fix the savegame.", 29);
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    assert_eq!((f.look_in("chat", &g).await, f.cards().len()), (0, 0), "a summary is no answer to the shadows");
    f.seat(&g, "seat", LONG, 28);
    assert_eq!(f.look_in("chat", &g).await, 1);

    // A real reply, then a summary on top, and another one being written.
    f.post(&f.p, &g, "Never mind the quest log, that was my mistake.", 0);
    f.seat(&g, "summary", "The savegame bug was solved.", 0);
    let running = f.seat(&g, "summary", "", 0);
    f.st.store.conn().execute("UPDATE messages SET status = 'running' WHERE id = ?1", [&running]).unwrap();
    f.answer("review", json!({"resolved": [{"card": 1, "line": 6, "quote": "The savegame bug was solved"}]}));
    f.turn("chat", &g).await;
    assert_eq!(f.cards()[0].status, "parked", "the summary settles nothing");
    f.seat(&g, "seat", "Good to hear.", 0);
    f.answer("review", json!({"resolved": [{"card": 1, "line": 5, "quote": "Never mind the quest log"}]}));
    f.turn("chat", &g).await;
    assert_eq!(f.cards()[0].status, "done");
}

#[tokio::test]
async fn only_the_users_own_wish_makes_a_card() {
    for (said, title, quote) in [
        ("You suggested to add a fishing minigame later. Why?", "Fishing minigame", "add a fishing minigame later"),
        ("What does \"add a fishing minigame later\" mean?", "Fishing minigame", "What does \"add a fishing minigame later\" mean"),
        ("Run the lamp tests again later and push it", "Run the lamp tests", "Run the lamp tests again later"),
        ("Please make the shadows of the lamps softer", "Softer shadows", "make the shadows of the lamps softer"),
        ("I don't want a fishing minigame, not even later", "Fishing minigame", "I don't want a fishing minigame"),
        ("A fishing minigame would be nice, but we don't need it", "Fishing minigame", "A fishing minigame would be nice"),
    ] {
        let f = fx();
        let item = f.user(said, 0);
        f.says(LONG, 0);
        f.answer("ideas", idea(1, title, quote));
        assert_eq!(f.look().await, 0, "{said}");
        assert_eq!(f.calls(), 1, "the model did suggest it");
        assert!(park_said(&f.st, &f.p, &f.c, title, "", quote, "Coordinator").is_err(), "{said}");
        let p = Proposal { project_id: &f.p, title, detail: "", category: MINE, kind: "thread", source_id: &f.c, item: &item, said: Said::ByUser, quote, by_label: "x", seen: None };
        assert!(f.st.store.add_proposed(&p).is_err(), "{said}");
        // The user can still save that very message.
        assert!(f.st.store.add_parked(NewParked { project_id: &f.p, title, source_kind: Some("thread"), source_id: Some(&f.c), source_item: Some(&item), by_label: "Justin", ..Default::default() }).unwrap().is_some());
    }
}

#[tokio::test]
async fn an_idea_the_user_took_back_since_is_not_parked() {
    for (later, n) in [("Actually, forget the photo mode.", 0), ("Never mind.", 0), ("The lamps look fine.", 1)] {
        let f = fx();
        f.user("Later we could add a photo mode for players.", 1);
        f.says(LONG, 1);
        f.user(later, 0);
        f.answer("ideas", idea(1, "Photo mode", "add a photo mode for players"));
        assert_eq!(f.look().await, n, "{later}");
    }
}

#[tokio::test]
async fn each_project_reads_its_own_part_of_a_group_chat_from_its_own_place() {
    let f = fx();
    let (other, _) = project(&f.st, "Other");
    let s = &f.st.store;
    let g = group(&f, &f.p);
    let read = |p: &str, why| { let (st, p, g) = (f.st.clone(), p.to_string(), g.clone()); async move { scan(&st, Some(&p), "chat", &g, why).await.unwrap() } };
    f.post(&f.p, &g, &format!("Later we should add a fishing minigame. {LONG}"), 9);
    f.answer("ideas", json!({"topics": [{"title": "Secret lamp shadows", "category": "Hearthlamps", "quote": "The lamps now cast shadows"}], "ideas": [{"source": 1, "title": "Fishing minigame", "quote": "add a fishing minigame"}]}));
    assert_eq!(read(&f.p, For::Turn).await, (1, 1));
    // Not read yet when the chat moves on.
    f.post(&f.p, &g, &format!("Some day I want a map editor for players of Hearthwood. {LONG}"), 8);
    s.set_chat_project(&g, &other).unwrap();
    s.rename_chat(&g, "Hearthwood plans").unwrap();
    f.post(&other, &g, &format!("Some day I want a replay system for races. {LONG}"), 7);
    f.answer("ideas", json!({"topics": [{"title": "Race replays", "category": "Tools", "quote": "a replay system"}], "ideas": [{"source": 1, "title": "Replay system", "quote": "I want a replay system"}]}));
    assert_eq!(read(&other, For::Turn).await, (1, 1), "its own first message is number 1");
    let asked = f.prompt();
    assert!(asked.contains("replay system for races"));
    for theirs in ["fishing", "map editor", "Hearthwood", "Secret lamp", "Hearthlamps"] {
        assert!(!asked.contains(theirs), "{theirs}: {asked}");
    }
    assert_eq!(s.parked(&other).unwrap().len(), 1);
    // Back again: the other project's reading didn't move this one's place.
    s.set_chat_project(&g, &f.p).unwrap();
    f.answer("ideas", idea(1, "Map editor", "I want a map editor for players"));
    assert_eq!(read(&f.p, For::Parking).await, (0, 1));
    assert!(!f.prompt().contains("replay system"));
}

#[tokio::test]
async fn a_reply_that_was_still_being_written_is_read_once_it_is_finished() {
    let f = fx();
    let s = &f.st.store;
    let g = group(&f, &f.p);
    f.post(&f.p, &g, "Please check why the savegame loses the quest log.", 50);
    f.seat(&g, "seat", "First the lamps.", 49);
    f.post(&f.p, &g, "Make the shadows softer.", 30);
    f.seat(&g, "seat", LONG, 28);
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    assert_eq!(f.look_in("chat", &g).await, 1);
    // Its row is there from the start, before a message that is finished first.
    let slow = f.seat(&g, "seat", "", 0);
    s.conn().execute("UPDATE messages SET status = 'running' WHERE id = ?1", [&slow]).unwrap();
    f.seat(&g, "seat", "The grass is greener.", 0);
    f.answer("review", json!({}));
    f.turn("chat", &g).await;
    s.finish_message(&slow, "The savegame keeps the quest log now.", "done", None, None).unwrap();
    f.answer("review", json!({"resolved": [{"card": 1, "line": 5, "quote": "keeps the quest log now"}]}));
    f.turn("chat", &g).await;
    assert_eq!(f.cards()[0].status, "done");
}

#[tokio::test]
async fn a_failed_reply_that_is_retried_settles_too() {
    let f = fx();
    let s = &f.st.store;
    let g = group(&f, &f.p);
    f.post(&f.p, &g, "Please check why the savegame loses the quest log.", 50);
    f.seat(&g, "seat", "First the lamps.", 49);
    f.post(&f.p, &g, "Make the shadows softer.", 30);
    let failed = f.seat(&g, "seat", "", 29);
    s.finish_message(&failed, "", "error", None, Some("limit")).unwrap();
    f.seat(&g, "seat", LONG, 28);
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    assert_eq!(f.look_in("chat", &g).await, 1);
    s.restart_message(&failed).unwrap();
    s.finish_message(&failed, "The savegame keeps the quest log now.", "done", None, None).unwrap();
    f.answer("review", json!({"resolved": [{"card": 1, "line": 4, "quote": "keeps the quest log now"}]}));
    f.turn("chat", &g).await;
    assert_eq!(f.cards()[0].status, "done");
}

#[tokio::test]
async fn ideas_and_index_stop_before_an_unfinished_message() {
    let f = fx();
    f.user(&format!("Hello. {LONG}"), 3);
    let send = uuid::Uuid::new_v4().to_string();
    f.st.store.record_human_send(&send, &f.p).unwrap();
    let half = f.st.store.add_item(&f.c, "user", "You", "Some day I want a map editor for players.", None, Some("sending"), Some(&format!("send-{send}"))).unwrap().id;
    f.age(&half, 2);
    f.says(LONG, 1);
    scan(&f.st, Some(&f.p), "thread", &f.c, For::Index).await.unwrap();
    f.look().await;
    f.st.store.update_item(&half, None, None, Some("sent")).unwrap();
    f.answer("ideas", json!({"topics": [{"title": "Map editor", "quote": "a map editor"}], "ideas": [{"source": 1, "title": "Map editor", "quote": "I want a map editor"}]}));
    assert_eq!(f.look().await, 1);
    assert_eq!(scan(&f.st, Some(&f.p), "thread", &f.c, For::Index).await.unwrap().0, 1);
}

#[tokio::test]
async fn a_request_that_was_put_off_held_or_picked_up_again_is_not_overlooked() {
    async fn run(ask: &str, reply: &str, next: &str, last: &str) -> usize {
        let f = fx();
        f.user(ask, 50);
        f.says(reply, 49);
        f.user(next, 30);
        f.says(last, 29);
        f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
        f.look().await
    }
    let (ask, reply, next) = ("Please check why the savegame loses the quest log.", "First the lamps.", "Make the shadows softer.");
    assert_eq!(run(ask, reply, next, LONG).await, 1, "the control");
    assert_eq!(run("Please check why the savegame loses the quest log. Wait with that until the lamps are done.", reply, next, LONG).await, 0, "held");
    assert_eq!(run("Later, please check why the savegame loses the quest log.", reply, next, LONG).await, 0, "put off");
    assert_eq!(run(ask, reply, "Put the quest log on hold and make the shadows softer.", LONG).await, 0, "held afterwards");
    assert_eq!(run(ask, reply, "Never mind that. Make the shadows softer.", LONG).await, 0, "taken back");
    assert_eq!(run(ask, "The savegame drops the quest log because a field is missing.", next, LONG).await, 0, "answered");
    assert_eq!(run(ask, reply, next, "Shadows done. The quest log in the savegame waits for your answer about the format.").await, 0, "held by the assistant");
}

#[tokio::test]
async fn only_a_reply_about_that_card_settles_it() {
    let f = fx();
    neglected(&f);
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    assert_eq!(f.look().await, 1);
    for (text, by_user) in [("The savegame loads twice as fast now.", false), ("The lamps are fixed and tested.", false), ("I'll look at the quest log in the savegame next.", false), ("The quest log in the savegame still isn't fixed.", false), ("What about the quest log in the savegame?", true), ("Never mind the lamps.", true)] {
        if by_user { f.user(text, 0) } else { f.says(text, 0) };
        let line = f.st.store.items(&f.c, None).unwrap().len();
        f.answer("review", json!({"resolved": [{"card": 1, "line": line, "quote": text}]}));
        f.turn("thread", &f.c).await;
        assert_eq!(f.cards()[0].status, "parked", "{text}");
    }
    f.says("The savegame keeps the quest log now.", 0);
    let line = f.st.store.items(&f.c, None).unwrap().len();
    f.answer("review", json!({"resolved": [{"card": 1, "line": line, "quote": "The savegame keeps the quest log now"}]}));
    f.turn("thread", &f.c).await;
    assert_eq!(f.cards()[0].status, "done");
}

#[tokio::test]
async fn one_send_to_both_seats_makes_one_card() {
    for dismissed in [None, Some("dropped"), Some("deleted")] {
        let f = fx();
        let s = &f.st.store;
        let a = s.accounts().unwrap()[0].id.clone();
        let second = s.create_thread_kind(&f.p, "Reviewer", "chat", "claude", &a, None, "read_only", "user", "reviewer").unwrap().id;
        let send = uuid::Uuid::new_v4().to_string();
        s.record_human_send(&send, &f.p).unwrap();
        let text = "Later we should add a fishing minigame by the river. I also want a map editor for players.";
        let copies: Vec<String> = [&f.c, &second].iter().map(|t| s.add_item(t, "user", "You", text, None, Some("sent"), Some(&format!("send-{send}"))).unwrap().id).collect();
        let first = park_said(&f.st, &f.p, &f.c, "Fishing minigame", "", "we should add a fishing minigame", "Coordinator").unwrap().unwrap();
        match dismissed {
            Some("deleted") => s.delete_parked(&first.id).unwrap(),
            Some(status) => { s.update_parked(&first.id, "Angling", "", status).unwrap(); }
            None => {}
        }
        // Other words of the same idea, from the other seat's copy.
        assert!(park_said(&f.st, &f.p, &second, "River pastime", "", "add a fishing minigame by the river", "Reviewer").unwrap().is_none(), "{dismissed:?}");
        assert!(park_said(&f.st, &f.p, &second, "Map editor", "", "I also want a map editor", "Reviewer").unwrap().is_some());
        // By hand, from either copy, it is one card as well.
        let save = |thread: &str, item: &str| s.add_parked(NewParked { project_id: &f.p, title: "Later we should", source_kind: Some("thread"), source_id: Some(thread), source_item: Some(item), by_label: "Justin", ..Default::default() }).unwrap();
        assert!(save(&f.c, &copies[0]).is_some() && save(&second, &copies[1]).is_none());
        // The same words in a new message are a dismissed idea all the same.
        f.user("Some day I want a fishing minigame by the river.", 0);
        assert!(park_said(&f.st, &f.p, &f.c, "Fishing minigame", "", "I want a fishing minigame by the river", "Coordinator").unwrap().is_none());
    }
}

#[test]
fn a_retitled_message_is_still_that_message_and_a_card_of_its_own_is_not() {
    let f = fx();
    let s = &f.st.store;
    let item = f.says("We could add a replay system.", 0);
    let save = |title: &str, item: Option<&str>| s.add_parked(NewParked { project_id: &f.p, title, source_kind: item.map(|_| "thread"), source_id: item.map(|_| f.c.as_str()), source_item: item, by_label: "Justin", ..Default::default() }).unwrap();
    let card = save("We could add a replay system.", Some(&item)).unwrap();
    // As the automatic title does a few seconds later.
    s.update_parked(&card.id, "Replay system", "Watch a race again", "next").unwrap();
    assert!(save("We could add a replay system.", Some(&item)).is_none(), "saved already");
    assert_eq!((f.cards().len(), f.cards()[0].title.as_str(), f.cards()[0].status.as_str()), (1, "Replay system", "next"));
    // Typed on the board: a card without a message, whatever that one is or was called.
    let own = save("Replay system", None).unwrap();
    let old = save("We could add a replay system.", None).unwrap();
    assert!(own.source_item.is_none() && old.source_item.is_none() && f.cards().len() == 3);
    assert!(save("Replay system", None).is_none(), "the same card typed twice");
    assert!(save("Another idea in it", Some(&item)).is_some(), "a title the user gives it is another card");
}

#[tokio::test]
async fn both_seats_count_when_an_idea_is_checked() {
    let f = fx();
    let s = &f.st.store;
    let a = s.accounts().unwrap()[0].id.clone();
    let second = s.create_thread_kind(&f.p, "Reviewer", "chat", "claude", &a, None, "read_only", "user", "reviewer").unwrap().id;
    let pasted = s.add_item(&second, "assistant", "Reviewer", "Later we should add a fishing minigame by the river.", None, None, None).unwrap().id;
    f.age(&pasted, 5);
    f.user("Later we should add a fishing minigame by the river.", 4);
    f.user("Some day I want a photo mode.", 3);
    f.user("I also want a map editor for players.", 3);
    f.typed(&f.p, &second, "Forget the photo mode, I don't want it.", 2);
    let park = |title: &str, quote: &str| park_said(&f.st, &f.p, &f.c, title, "", quote, "Coordinator");
    assert!(park("Fishing minigame", "add a fishing minigame by the river").is_err(), "pasted from the other seat");
    assert!(park("Photo mode", "I want a photo mode").is_err(), "taken back at the other seat");
    assert!(park("Map editor", "I also want a map editor").unwrap().is_some());
    // Said, repeated by an assistant, and said again: the first time counts.
    let first = f.user("Some day I want a replay system for races.", 2);
    f.says("Noted: some day I want a replay system for races.", 1);
    f.user("Some day I want a replay system for races.", 0);
    assert_eq!(park("Replay system", "I want a replay system for races").unwrap().unwrap().source_item, Some(first));
}

#[tokio::test]
async fn a_message_that_is_sent_again_is_read_after_all() {
    let f = fx();
    let send = uuid::Uuid::new_v4().to_string();
    f.st.store.record_human_send(&send, &f.p).unwrap();
    let id = f.st.store.add_item(&f.c, "user", "You", &format!("Some day I want a map editor for players. {LONG}"), None, Some("failed"), Some(&format!("send-{send}"))).unwrap().id;
    f.age(&id, 2);
    f.user(&format!("Hello. {LONG}"), 1);
    assert_eq!(f.look().await, 0);
    f.st.store.update_item(&id, None, None, Some("sent")).unwrap();
    f.answer("ideas", idea(1, "Map editor", "I want a map editor"));
    assert_eq!(f.look().await, 1);
}

#[tokio::test]
async fn a_long_conversation_loses_no_message_of_the_users() {
    let f = fx();
    f.user("Some day I want a map editor for players.", 9);
    for n in 0..12 { f.says(&format!("{n} {}", LONG.repeat(30)), 8); }
    f.answer("ideas", idea(1, "Map editor", "I want a map editor"));
    assert_eq!(f.look().await, 1);
    assert!(f.prompt().contains("I want a map editor") && f.prompt().len() < 30_000);
    // More of the user's own words than fit: the rest waits for the next scan.
    for n in 0..7 { f.user(&format!("{n} {}", LONG.repeat(35)), 5); f.age(&f.st.store.items(&f.c, None).unwrap().pop().unwrap().id, 7 - n / 2); }
    f.user("Some day I want a replay system for races.", 1);
    f.answer("ideas", json!({}));
    f.look().await;
    assert!(!f.prompt().contains("replay system"));
    f.look().await;
    assert!(f.prompt().contains("replay system"));
}

#[tokio::test]
async fn a_chat_without_a_project_reads_only_what_was_said_without_one() {
    let f = fx();
    let s = &f.st.store;
    let g = group(&f, &f.p);
    f.post(&f.p, &g, &format!("The secret of Hearthwood. {LONG}"), 3);
    s.conn().execute("UPDATE chats SET project_id = NULL WHERE id = ?1", [&g]).unwrap();
    assert_eq!(scan(&f.st, None, "chat", &g, For::Index).await.unwrap(), (0, 0));
    assert_eq!(f.calls(), 0);
    assert!(s.park_scan(&g).unwrap().is_some(), "and it isn't tried forever");
    s.add_message(NewMessage { chat_id: &g, seat_id: None, speaker: "user", label: "You", text: &format!("Something else. {LONG}"), status: "done", exchange: 0 }).unwrap();
    f.answer("ideas", json!({"topics": [{"title": "Something else", "quote": "Something else"}]}));
    assert_eq!(scan(&f.st, None, "chat", &g, For::Index).await.unwrap(), (1, 0));
    assert!(!f.prompt().contains("Hearthwood"));
}

#[test]
fn older_group_messages_belong_where_their_chat_always_was() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("old.sqlite");
    let (p, q, stayed, moved) = {
        let s = Store::open(&path).unwrap();
        let make = |n: &str| s.create_project(&ProjectInput { name: n.into(), short: n.to_lowercase(), ..Default::default() }).unwrap().id;
        let (p, q) = (make("P"), make("Q"));
        let chat = |to: &[&String]| {
            let g = s.create_chat("group", "Talk").unwrap().id;
            for t in to { s.set_chat_project(&g, t).unwrap(); }
            // From before sends were bound to a project, and after.
            s.add_message(NewMessage { chat_id: &g, seat_id: None, speaker: "user", label: "You", text: "Hello", status: "done", exchange: 0 }).unwrap();
            if to.len() == 1 {
                s.post_group_once(&crate::outgoing::Attempt::begin(None).unwrap(), &s.chat(&g).unwrap(), "You", "Hello again", &["an image".to_string()]).unwrap();
            }
            g
        };
        let (stayed, moved) = (chat(&[&p]), chat(&[&q, &p]));
        s.conn().execute_batch("DROP TRIGGER message_project; DROP TABLE message_projects;").unwrap();
        (p, q, stayed, moved)
    };
    let s = Store::open(&path).unwrap();
    assert_eq!(s.messages_of(Some(&p), &stayed).unwrap().len(), 1);
    assert!(s.messages_of(Some(&p), &moved).unwrap().is_empty() && s.messages_of(Some(&q), &moved).unwrap().is_empty(), "not certain");
}

#[test]
fn a_message_sent_again_during_a_scan_is_not_passed_over() {
    let f = fx();
    let s = &f.st.store;
    let (late, read) = (f.user("Some day I want a map editor for players.", 3), f.user("Hello", 2));
    let at = |id: &str| s.item(id).unwrap().created_at;
    let known: HashSet<String> = [read.clone()].into();
    s.finish_scan(&["k".into()], "thread", &f.c, &known, 0, at(&read)).unwrap();
    assert_eq!(s.park_scan("k").unwrap().unwrap().0, at(&late) - 1, "it goes back to the one the scan didn't know");
    s.finish_scan(&["k".into()], "thread", &f.c, &[late, read.clone()].into(), 0, at(&read)).unwrap();
    assert_eq!(s.park_scan("k").unwrap().unwrap().0, at(&read));
}

#[tokio::test]
async fn words_a_worker_once_used_are_still_the_users_to_use() {
    let f = fx();
    let w = f.st.store.create_thread(&f.p, "Old build", "t", "claude", "a", None, "read_only", "user").unwrap().id;
    let old = f.st.store.add_item(&w, "assistant", "Worker", "The map editor for players of the old build is unused. We could add a replay system for races there.", None, None, None).unwrap().id;
    f.age(&old, 90);
    f.user("Later we should add:\n- photo mode\n- map editor for players", 1);
    f.user("We could add a replay system for races there.", 1);
    assert!(park_said(&f.st, &f.p, &f.c, "Map editor", "", "map editor for players", "Coordinator").unwrap().is_some());
    assert!(park_said(&f.st, &f.p, &f.c, "Replay system", "", "add a replay system for races there", "Coordinator").is_err(), "pasted from the worker");
}

/// The user presses send. Whether it gets through is up to `ok`.
async fn send(f: &Fx, thread: &str, id: &str, text: &str, ok: bool) {
    let sink: crate::chats::Sink = Arc::new(|_, _| {});
    let attempt = crate::outgoing::Attempt::begin(Some(id)).unwrap();
    let went = attempt.deliver(&f.st.store, &sink, thread, "You", text, None, async { if ok { Ok(()) } else { anyhow::bail!("offline") } }).await;
    assert_eq!(went.is_ok(), ok);
}

#[tokio::test]
async fn a_failed_message_that_gets_through_while_a_scan_reads_makes_one_card() {
    // Its place is among the lines the scan reads, or before all of them.
    for (why, seen_before) in [(For::Parking, false), (For::Turn, false), (For::Parking, true), (For::Turn, true)] {
        let f = fx();
        let id = uuid::Uuid::new_v4().to_string();
        f.st.store.record_human_send(&id, &f.p).unwrap();
        let text = "Some day I want a map editor for players.";
        send(&f, &f.c, &id, text, false).await;
        let item = f.st.store.items(&f.c, None).unwrap()[0].id.clone();
        f.age(&item, 5);
        let hello = f.user(&format!("Hello. {LONG}"), 4);
        if seen_before {
            let at = f.st.store.item(&hello).unwrap().created_at;
            f.st.store.set_park_scan(&scan_key("ideas", &f.p, &f.c), at).unwrap();
            f.st.store.set_index_scan(Some(&f.p), &f.c, at).unwrap();
            // As if that was a while ago.
            f.st.store.conn().execute("UPDATE park_scans SET scanned_at = 0", []).unwrap();
        }
        f.user(&format!("The shadows look good. {LONG}"), 3);

        let hold = f.tmp.path().join("hold");
        std::fs::write(&hold, "").unwrap();
        let (st, p, c) = (f.st.clone(), f.p.clone(), f.c.clone());
        let running = tokio::spawn(async move { scan(&st, Some(&p), "thread", &c, why).await.unwrap() });
        for _ in 0..2400 {
            if f.calls() == 1 { break }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(f.calls(), 1, "the model is reading");
        assert!(!f.prompt().contains("map editor"), "a message that failed hasn't been said");
        send(&f, &f.c, &id, text, true).await;
        std::fs::remove_file(&hold).unwrap();
        assert_eq!(running.await.unwrap().1, 0);

        f.answer("ideas", idea(1, "Map editor", "I want a map editor"));
        for _ in 0..3 {
            f.st.store.conn().execute("UPDATE park_scans SET scanned_at = 0", []).unwrap();
            scan(&f.st, Some(&f.p), "thread", &f.c, why).await.unwrap();
            assert_eq!(f.cards().iter().map(|c| c.source_item.as_deref()).collect::<Vec<_>>(), [Some(item.as_str())], "seen before: {seen_before}");
        }
    }
}

#[tokio::test]
async fn either_seat_being_held_up_means_nothing_is_overlooked() {
    async fn run(held: &str, status: &str, half: Option<&str>) -> usize {
        let f = fx();
        let a = f.st.store.accounts().unwrap()[0].id.clone();
        let second = f.st.store.create_thread_kind(&f.p, "Reviewer", "chat", "claude", &a, None, "read_only", "user", "reviewer").unwrap().id;
        f.st.store.set_thread_status(&second, "idle", None).unwrap();
        neglected(&f);
        let seat = if held == "first" { f.c.clone() } else { second };
        f.st.store.set_thread_status(&seat, status, None).unwrap();
        if let Some(s) = half {
            f.st.store.add_item(&seat, "user", "You", "And the harbor?", None, Some(s), None).unwrap();
        }
        f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
        f.look().await
    }
    let mut runs = vec![];
    for seat in ["first", "second"] {
        for (status, half, want) in [("idle", None, 1), ("stopped", None, 1), ("idle", Some("sent"), 1), ("idle", Some("cloud_acknowledged"), 1),
            ("usage_limit", None, 0), ("failed", None, 0), ("running", None, 0), ("queued", None, 0), ("idle", Some("sending"), 0), ("idle", Some("failed"), 0), ("idle", Some("cloud_sending"), 0)] {
            runs.push(async move { assert_eq!(run(seat, status, half).await, want, "{seat} seat, {status}, {half:?}") });
        }
    }
    futures_util::future::join_all(runs).await;
}

#[tokio::test]
async fn words_shared_with_a_card_leave_it_open_in_a_scan() {
    let f = fx();
    neglected(&f);
    f.answer("review", overlooked(1, 3, "Quest log lost in savegame", ASK));
    assert_eq!(f.look().await, 1);
    for (text, by_user, want) in [("I fixed the quest log icon in the savegame menu.", false, "parked"), ("The savegame lost the quest log again.", true, "parked"), ("Please get the savegame quest log fixed.", true, "parked"),
        ("Never mind the lamps, the savegame loses the quest log.", true, "parked"), ("I fixed the quest log in the savegame.", false, "done")] {
        if by_user { f.user(text, 0) } else { f.says(text, 0) };
        let line = f.st.store.items(&f.c, None).unwrap().len();
        f.answer("review", json!({"resolved": [{"card": 1, "line": line, "quote": text}]}));
        f.turn("thread", &f.c).await;
        assert_eq!(f.cards()[0].status, want, "{text}");
    }
}

impl Fx {
    /// A database from before Council kept which project a message was written for.
    fn forget_projects(&self) {
        let c = self.st.store.conn();
        c.execute_batch("DROP TRIGGER message_project; DROP TABLE message_projects;").unwrap();
        crate::store::init_parked(&c).unwrap();
    }
    fn unlink(&self, chat: &str) {
        self.st.store.conn().execute("UPDATE chats SET project_id = NULL WHERE id = ?1", [chat]).unwrap();
    }
}

#[tokio::test]
async fn older_messages_from_before_a_chat_was_linked_stay_out_of_the_project() {
    let f = fx();
    let s = &f.st.store;
    // Written while the chat had no project. Linking it once is all that ever happened to it.
    let g = s.create_chat("group", "Talk").unwrap().id;
    let post = |project: Option<&str>, text: &str| {
        let send = uuid::Uuid::new_v4().to_string();
        if let Some(p) = project { s.record_human_send(&send, p).unwrap(); }
        s.post_group_once(&crate::outgoing::Attempt::begin(Some(&send)).unwrap(), &s.chat(&g).unwrap(), "You", text, &[]).unwrap();
    };
    post(None, &format!("My tax letter. {LONG}"));
    f.seat(&g, "seat", "The tax letter is ready.", 0);
    s.set_chat_project(&g, &f.p).unwrap();
    post(Some(&f.p), &format!("Some day I want a map editor. {LONG}"));
    f.seat(&g, "seat", "The harbor is ready.", 0);
    f.forget_projects();
    assert_eq!(s.messages_of(Some(&f.p), &g).unwrap().len(), 2, "what was certainly written for it, and what followed");
    scan(&f.st, Some(&f.p), "chat", &g, For::Index).await.unwrap();
    assert!(f.prompt().contains("map editor") && f.prompt().contains("harbor") && !f.prompt().contains("tax"), "{}", f.prompt());
}

#[tokio::test]
async fn a_moved_chats_title_goes_to_no_other_model_call() {
    let f = fx();
    let s = &f.st.store;
    let (other, _) = project(&f.st, "Other");
    let say = |g: &str| s.add_message(NewMessage { chat_id: g, seat_id: None, speaker: "user", label: "You", text: &format!("Something else. {LONG}"), status: "done", exchange: 0 }).unwrap();
    // Named while it was Hearthwood's, and nothing had been said yet. Then taken out, or moved.
    for to in [None, Some(&other)] {
        let g = group(&f, &f.p);
        s.rename_chat(&g, "Hearthwood secrets").unwrap();
        match to { Some(p) => s.set_chat_project(&g, p).unwrap(), None => f.unlink(&g) }
        say(&g);
        scan(&f.st, to.map(|p| p.as_str()), "chat", &g, For::Index).await.unwrap();
        assert!(f.prompt().contains("Something else") && !f.prompt().contains("Hearthwood secrets"), "{to:?}");
    }
    // An Ask chat never had a project. Its title helps.
    let ask = s.create_chat("ask", "Loot tables").unwrap().id;
    say(&ask);
    scan(&f.st, None, "chat", &ask, For::Index).await.unwrap();
    assert!(f.prompt().contains("Loot tables"));
}

#[tokio::test]
async fn bringing_a_dropped_card_back_keeps_the_users_words() {
    let f = fx();
    let s = &f.st.store;
    let item = f.says("A replay system would suit the races.", 1);
    let save = || s.add_parked(NewParked { project_id: &f.p, title: "A replay system would", detail: "A replay system would suit the races.", source_kind: Some("thread"), source_id: Some(&f.c), source_item: Some(&item), by_label: "Sam" }).unwrap();
    f.answer("ideas", json!({"title": "Model title", "detail": "Model detail"}));
    let settled = |id: String, calls: usize| { let f = &f; async move {
        for _ in 0..40 { if f.calls() > calls { break } tokio::time::sleep(Duration::from_millis(50)).await; }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let c = f.st.store.parked_one(&id).unwrap();
        (c.title, c.detail, c.status)
    } };
    let words = |t: &str, d: &str, s: &str| (t.to_string(), d.to_string(), s.to_string());

    let card = save().unwrap();
    crate::knowledge::auto_title_parked(f.st.clone(), card.id.clone());
    assert_eq!(settled(card.id.clone(), 0).await, words("Model title", "Model detail", "parked"), "a new card gets a title");
    for title in ["My own title", "A replay system would"] {
        s.update_parked(&card.id, title, "My own detail", "dropped").unwrap();
        let back = save().unwrap();
        assert_eq!(back.id, card.id);
        let calls = f.calls();
        crate::knowledge::auto_title_parked(f.st.clone(), back.id.clone());
        assert_eq!(settled(back.id, calls).await, words(title, "My own detail", "parked"));
    }
}

#[tokio::test]
async fn a_card_edited_while_it_is_being_titled_keeps_the_edit() {
    for (title, detail) in [("Races", "Mine"), ("Mine", "The races need replays."), ("Races", "The races need replays.")] {
        let f = fx();
        let s = &f.st.store;
        let card = s.add_parked(NewParked { project_id: &f.p, title: "Races", detail: "The races need replays.", by_label: "Sam", ..Default::default() }).unwrap().unwrap();
        f.answer("ideas", json!({"title": "Model title", "detail": "Model detail"}));
        let hold = f.tmp.path().join("hold");
        std::fs::write(&hold, "").unwrap();
        crate::knowledge::auto_title_parked(f.st.clone(), card.id.clone());
        for _ in 0..400 { if f.calls() == 1 { break } tokio::time::sleep(Duration::from_millis(25)).await; }
        let edited = (title, detail) != ("Races", "The races need replays.");
        s.update_parked(&card.id, title, detail, "next").unwrap();
        std::fs::remove_file(&hold).unwrap();
        for _ in 0..40 { if s.parked_one(&card.id).unwrap().title == "Model title" { break } tokio::time::sleep(Duration::from_millis(25)).await; }
        let c = s.parked_one(&card.id).unwrap();
        let want = if edited { (title, detail) } else { ("Model title", "Model detail") };
        assert_eq!((c.title.as_str(), c.detail.as_str(), c.status.as_str()), (want.0, want.1, "next"));
    }
}

#[tokio::test]
async fn the_grace_starts_when_the_message_got_through() {
    let f = fx();
    let id = uuid::Uuid::new_v4().to_string();
    f.st.store.record_human_send(&id, &f.p).unwrap();
    let text = "Please check why the savegame loses the quest log.";
    send(&f, &f.c, &id, text, false).await;
    let item = f.st.store.items(&f.c, None).unwrap()[0].id.clone();
    f.age(&item, 60);
    f.user("How are the lamps?", 50);
    f.says(LONG, 49);
    send(&f, &f.c, &id, text, true).await;
    f.answer("review", overlooked(1, 2, "Quest log lost in savegame", ASK));
    assert_eq!(f.look().await, 0, "it got through just now");
    // A day and a half later. What was said before it got through is no moving on from it.
    let delivered = |hours: i64| { f.st.store.conn().execute("UPDATE park_delivered SET at = ?1 WHERE item_id = ?2", params![now_ms() - hours * HOUR, item]).unwrap(); };
    delivered(36);
    f.st.store.conn().execute("DELETE FROM park_scans", []).unwrap();
    assert_eq!(f.look().await, 0, "nothing was said since");
    f.user("Make the shadows softer.", 30);
    f.says(LONG, 29);
    f.answer("review", overlooked(1, 4, "Quest log lost in savegame", ASK));
    delivered(20);
    assert_eq!(f.look().await, 0, "still within the grace");
    delivered(36);
    f.answer("review", overlooked(1, 2, "Quest log lost in savegame", ASK));
    assert_eq!(f.look().await, 0, "that was said before it got through");
    f.answer("review", overlooked(1, 4, "Quest log lost in savegame", ASK));
    assert_eq!(f.look().await, 1);
}

#[tokio::test]
async fn messages_sent_in_the_same_moment_are_all_read() {
    let f = fx();
    let at = now_ms() - 5 * HOUR;
    let big = LONG.repeat(35);
    // More than fits, and the cut would fall between two of the same millisecond.
    for n in 0..3 { let id = f.user(&format!("Part {n}. {big}"), 6); f.st.store.conn().execute("UPDATE thread_items SET created_at = ?1 WHERE id = ?2", params![at - 10 + n, id]).unwrap(); }
    for text in [format!("Part 4. {big}"), format!("Some day I want a map editor. {big}"), format!("Later we should add a replay system. {big}")] {
        let id = f.user(&text, 5);
        f.st.store.conn().execute("UPDATE thread_items SET created_at = ?1 WHERE id = ?2", params![at, id]).unwrap();
    }
    let mut seen = String::new();
    for _ in 0..3 { f.look().await; seen += &f.prompt(); }
    for t in ["Part 0", "Part 2", "Part 4", "map editor", "replay system"] { assert!(seen.contains(t), "{t}"); }
}

#[tokio::test]
async fn sends_that_overlap_are_each_read_once_they_got_through() {
    let f = fx();
    let sink: crate::chats::Sink = Arc::new(|_, _| {});
    let (slow, quick) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
    for id in [&slow, &quick] { f.st.store.record_human_send(id, &f.p).unwrap(); }
    let (go, gate) = tokio::sync::oneshot::channel::<()>();
    let first = crate::outgoing::Attempt::begin(Some(&slow)).unwrap();
    let a = async {
        first.deliver(&f.st.store, &sink, &f.c, "You", &format!("Some day I want a map editor. {LONG}"), None, async { gate.await.unwrap(); Ok(()) }).await.unwrap();
    };
    let b = async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        send(&f, &f.c, &quick, &format!("Later we should add a replay system. {LONG}"), true).await;
        f.look().await;
        let early = f.prompt();
        go.send(()).unwrap();
        early
    };
    let (_, early) = tokio::join!(a, b);
    assert!(!early.contains("map editor"));
    f.look().await;
    assert!(f.prompt().contains("map editor") && f.prompt().contains("replay system"));
}

#[tokio::test]
async fn a_chat_that_moves_while_it_is_read_is_read_again_when_it_is_back() {
    let f = fx();
    let s = &f.st.store;
    let (other, _) = project(&f.st, "Other");
    let g = group(&f, &f.p);
    f.post(&f.p, &g, &format!("Some day I want a map editor. {LONG}"), 1);
    f.answer("ideas", json!({"topics": [{"title": "Map editor", "quote": "map editor"}], "ideas": [{"source": 1, "title": "Map editor", "quote": "I want a map editor"}]}));
    let hold = f.tmp.path().join("hold");
    std::fs::write(&hold, "").unwrap();
    let (st, p, c) = (f.st.clone(), f.p.clone(), g.clone());
    let running = tokio::spawn(async move { scan(&st, Some(&p), "chat", &c, For::Turn).await.unwrap() });
    for _ in 0..2400 { if f.calls() == 1 { break } tokio::time::sleep(Duration::from_millis(50)).await; }
    s.set_chat_project(&g, &other).unwrap();
    std::fs::remove_file(&hold).unwrap();
    assert_eq!(running.await.unwrap(), (0, 0));
    assert!(f.cards().is_empty() && s.parked(&other).unwrap().is_empty());
    s.set_chat_project(&g, &f.p).unwrap();
    assert_eq!(scan(&f.st, Some(&f.p), "chat", &g, For::Turn).await.unwrap(), (1, 1));
}
