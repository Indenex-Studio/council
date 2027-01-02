//! Graphical work: the user's own words go to the worker, it shows a few different looks in a quick
//! demo, the user picks one on a card, and only then is it built. The reviewer gets the same words and
//! the same pictures, so it can compare the real thing with the pick.
//!
//! Each graphical worker has one row in `worker_looks`. What was picked isn't stored there: it is read
//! from the answered card (`decisions.looks`), so the card and the state can't disagree. Graphical
//! workers from before this have no row and go on the way they began ([`LEGACY`]).
use super::{autopilot, git};
use crate::state::AppState;
use crate::store::{now_ms, Decision, Store, Thread, Visual};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

/// Where demos and pictures go on the worker's branch. Nothing else may change before the pick.
pub(crate) const OWN: &str = ".council/";
/// Between the picked look's name and what the user wants different about it (`DecisionCard.svelte`).
const CHANGE: &str = "\nChange: ";
const FIRST_ROUND: usize = 3;
const MOST: usize = 4;

pub(crate) fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS worker_looks(
            thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            words TEXT NOT NULL,
            tweak TEXT,
            earlier TEXT,
            source TEXT,
            told TEXT);",
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Look {
    pub name: String,
    #[serde(default)]
    pub note: String,
    pub images: Vec<String>,
}

struct Plan {
    /// What the user wrote about it, word for word.
    words: Vec<String>,
    /// Why there are no looks to pick from.
    tweak: Option<String>,
    /// The worker whose pick this one goes on from, because it is about the same words.
    earlier: Option<String>,
    /// The branch it started from, whose changes aren't its own.
    source: Option<String>,
    /// The last answered card that the worker knows of.
    told: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Stage {
    Tweak(String),
    /// Nothing shown yet.
    Demos,
    Waiting,
    /// The user wanted none of them, and said this.
    Again(String),
    Picked { look: Look, change: Option<String>, asked_at: i64 },
}

/// Graphical work that wasn't named as such is the usual way a request about looks gets lost.
const LOOKS_LIKE: &[&str] = &[
    "look better", "looks", "looking", "nicer", "prettier", "ugly", "visual", "visuals", "graphics", "shader", "shaders", "texture", "textures",
    "lighting", "particle", "particles", "animation", "animations", "sprite", "sprites", "skybox", "rain", "snow", "fog", "redesign", "restyle", "artwork",
];

fn about_looks(text: &str) -> Option<&'static str> {
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    LOOKS_LIKE.iter().copied().find(|phrase| {
        let phrase: Vec<&str> = phrase.split(' ').collect();
        words.windows(phrase.len()).any(|w| w == phrase)
    })
}

/// A lead can't look after graphical work: no user is in its chat to pick a look. `visual` is its own
/// word on what it starts, and false has to be said when the task sounds like it.
pub(crate) fn led(args: &Value) -> Result<()> {
    const BACK: &str = "Do the rest of your deliverable, and tell the coordinator in your report what is left to do here, so that it starts that worker itself and the user picks a look first";
    ensure!(args["visual"] != true, "Nothing was started: graphical work isn't a lead's. {BACK}");
    let text = format!("{} {}", args["title"].as_str().unwrap_or_default(), args["task"].as_str().unwrap_or_default());
    if let Some(word) = about_looks(&text).filter(|_| args["visual"] != false) {
        bail!("Nothing was started: the task says {word:?}. If the user will judge the result by looking at it, it isn't a lead's work. {BACK}. Pass visual=false only when nothing they see changes");
    }
    Ok(())
}

/// The part of a `spawn_worker` call that is about looks. None for work that isn't graphical.
pub(crate) fn request(st: &AppState, project: &str, args: &Value) -> Result<Option<Value>> {
    let edits = args["permission_profile"] != "read_only" && !args["review_of"].is_string();
    if args["visual"] != true {
        for key in ["user_words", "small_tweak"] {
            ensure!(args.get(key).is_none(), "{key} only goes with visual=true");
        }
        if args.get("visual").is_none() && edits {
            let text = format!("{} {}", args["title"].as_str().unwrap_or_default(), args["task"].as_str().unwrap_or_default());
            if let Some(word) = about_looks(&text) {
                bail!("Nothing was started: say whether this is graphical work (the task says {word:?}). Pass visual=true when the user will judge the result by looking at it, also when the change itself is code, or visual=false when nothing they see changes");
            }
        }
        return Ok(None);
    }
    if !edits {
        return Ok(None);
    }
    let tweak = match args.get("small_tweak") {
        None => None,
        Some(v) => Some(v.as_str().map(str::trim).filter(|w| !w.is_empty()).context("small_tweak says why no looks are needed, in one sentence")?),
    };
    let source = args["start_from_branch"].as_str().map(str::trim).filter(|b| !b.is_empty());
    let earlier = match source {
        Some(branch) => st.store.threads(Some(project))?.into_iter().rev().find(|t| t.visual && t.branch.as_deref() == Some(branch)),
        None => None,
    };
    let before = earlier.as_ref().map(|t| plan(&st.store, &t.id)).transpose()?.flatten();
    let words = match args.get("user_words") {
        Some(v) if before.is_some() && v.as_array().is_some_and(Vec::is_empty) => before.as_ref().map(|p| p.words.clone()).unwrap_or_default(),
        Some(v) => {
            let words: Vec<String> = serde_json::from_value(v.clone()).context("user_words is a list of quotes")?;
            quoted(&st.store, project, &words)?;
            words
        }
        None => match &before {
            Some(p) => p.words.clone(),
            None => bail!("Nothing was started: graphical work needs user_words, the user's own messages about it, copied word for word. The worker and its reviewer judge the result by them. Pass an empty list only if the user never wrote about it"),
        },
    };
    // Another complaint needs a pick of its own, also on the same branch.
    let same = before.is_some_and(|p| words.iter().all(|w| p.words.iter().any(|old| fold(old).contains(&fold(w)))));
    let earlier = earlier.filter(|_| same).map(|t| t.id);
    Ok(Some(json!({"words": words, "tweak": tweak, "earlier": earlier, "source": source})))
}

/// Text as it is compared: without what copying changes, such as capitals, line breaks and bold.
fn fold(text: &str) -> String {
    let text = text.to_lowercase().replace(['“', '”'], "\"").replace(['‘', '’'], "'").replace(['–', '—'], "-").replace('…', "...").replace(['*', '`'], "");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Refuse a quote that the user never wrote: a summary is how a request gets narrowed.
pub(crate) fn quoted(store: &Store, project: &str, words: &[String]) -> Result<()> {
    ensure!(words.len() <= 10 && words.iter().all(|w| w.chars().count() <= 8_000), "user_words takes at most 10 quotes of 8,000 characters");
    let mut left: Vec<(usize, String)> = words.iter().enumerate().map(|(i, w)| (i, fold(w))).collect();
    ensure!(left.iter().all(|(_, w)| !w.is_empty()), "Empty quote in user_words");
    if left.is_empty() {
        return Ok(());
    }
    // Any project's chat: they may have asked for it elsewhere. Of workers' threads only this project's.
    const SAID: &str = "SELECT i.text FROM thread_items i JOIN threads t ON t.id=i.thread_id
            WHERE i.kind='user' AND i.label NOT IN ('Council','Coordinator','Lead') AND (t.kind<>'worker' OR (t.project_id=?1 AND t.created_by='user'))
         UNION ALL SELECT answer FROM decisions WHERE project_id=?1 AND answer IS NOT NULL";
    // Read first and compared after, so that others don't wait for the store meanwhile.
    let said: Vec<String> = store.conn().prepare(SAID)?.query_map([project], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for text in said.iter().rev().map(|t| fold(t)) {
        // A word or two out of a message would narrow the request again.
        left.retain(|(_, w)| !(text == *w || w.split(' ').count() >= 3 && text.contains(w.as_str())));
        if left.is_empty() {
            return Ok(());
        }
    }
    bail!("Nothing was done: the user never wrote {:?} in a chat. Copy their whole message into user_words exactly, without summing it up. What they wrote only elsewhere, such as in a GitHub issue, goes into the task instead", words[left[0].0].chars().take(200).collect::<String>())
}

/// Recorded with the thread, before anything starts. `asked` comes from [`request`]. A worker that the
/// user started by hand has their words as its task.
pub(crate) fn enrol(store: &Store, t: &Thread, asked: Option<&Value>, by_user: bool) -> Result<()> {
    let words = match asked.and_then(|a| a.get("words")) {
        Some(w) => w.clone(),
        None if by_user => json!([t.task]),
        None => json!([]),
    };
    let text = |key: &str| asked.and_then(|a| a[key].as_str());
    store.conn().execute("INSERT INTO worker_looks(thread_id,words,tweak,earlier,source) VALUES(?1,?2,?3,?4,?5)", params![t.id, words.to_string(), text("tweak"), text("earlier"), text("source")])?;
    Ok(())
}

fn plan(store: &Store, thread: &str) -> Result<Option<Plan>> {
    let row = store.conn().query_row("SELECT words,tweak,earlier,source,told FROM worker_looks WHERE thread_id=?1", [thread], |r| {
        Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    }).optional()?;
    row.map(|(words, tweak, earlier, source, told)| Ok(Plan { words: serde_json::from_str(&words)?, tweak, earlier, source, told })).transpose()
}

/// The newest card that asked about this worker's looks.
fn last_card(store: &Store, thread: &str) -> Result<Option<Decision>> {
    let id: Option<String> = store.conn().query_row("SELECT id FROM decisions WHERE looks_for=?1 ORDER BY rowid DESC LIMIT 1", [thread], |r| r.get(0)).optional()?;
    id.map(|id| store.decision(&id)).transpose()
}

fn looks_of(d: &Decision) -> Vec<Look> {
    d.looks.clone().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn answered_stage(d: &Decision) -> Stage {
    let Some(answer) = d.answer.as_deref() else { return Stage::Waiting };
    let (name, change) = match answer.split_once(CHANGE) {
        Some((name, change)) => (name, Some(change.trim().to_string()).filter(|c| !c.is_empty())),
        None => (answer, None),
    };
    match looks_of(d).into_iter().find(|l| l.name == name.trim()) {
        Some(look) => Stage::Picked { look, change, asked_at: d.ts },
        None => Stage::Again(answer.to_string()),
    }
}

/// The card that says where this work stands: its own, or that of the work it goes on from.
fn card(store: &Store, thread: &str, plan: &Plan) -> Result<Option<Decision>> {
    let (mut card, mut earlier, mut steps) = (last_card(store, thread)?, plan.earlier.clone(), 0);
    while let (None, Some(id), true) = (&card, &earlier, steps < 20) {
        card = last_card(store, id)?;
        earlier = self::plan(store, id)?.and_then(|p| p.earlier);
        steps += 1;
    }
    Ok(card)
}

fn stage(store: &Store, thread: &str, plan: &Plan) -> Result<Stage> {
    // Looks that were shown after all count, also for a tweak.
    if let Some(own) = last_card(store, thread)? {
        return Ok(answered_stage(&own));
    }
    Ok(match (card(store, thread, plan)?.map(|d| answered_stage(&d)), &plan.tweak) {
        (Some(picked @ Stage::Picked { .. }), _) => picked,
        (_, Some(why)) => Stage::Tweak(why.clone()),
        (Some(again @ Stage::Again(_)), None) => again,
        // An open card of the earlier worker is answered there.
        _ => Stage::Demos,
    })
}

const NOT_PICKED: &str = "the user hasn't picked a look yet";

fn unpicked(s: &Stage) -> bool {
    !matches!(s, Stage::Tweak(_) | Stage::Picked { .. })
}

/// Whether this worker may only make demos for now, so it uses none of the files it was given.
pub(crate) fn only_demos(store: &Store, thread: &str) -> Result<bool> {
    Ok(match plan(store, thread)? {
        Some(p) => unpicked(&stage(store, thread, &p)?),
        None => false,
    })
}

/// Why the finished look can't go to the user for sign-off yet.
pub(crate) fn signoff_held(st: &AppState, t: &Thread) -> Result<Option<String>> {
    let Some(p) = plan(&st.store, &t.id)? else { return Ok(None) };
    Ok(unpicked(&stage(&st.store, &t.id, &p)?).then(|| format!("Nothing was asked: {NOT_PICKED}. Share a picture of each look as kind \"concept\", then call request_look_pick")))
}

/// Why a review would have nothing to compare yet.
pub(crate) fn review_held(st: &AppState, t: &Thread) -> Result<Option<String>> {
    let Some(p) = plan(&st.store, &t.id)? else { return Ok(None) };
    let since = match stage(&st.store, &t.id, &p)? {
        Stage::Tweak(_) => 0,
        Stage::Picked { asked_at, .. } => asked_at,
        _ => return Ok(Some(format!("{NOT_PICKED}. Demos get no review: bring them to the user with request_look_pick"))),
    };
    let shown = st.store.visuals(&t.project_id, Some(&t.id))?.iter().any(|v| v.kind == "final" && v.created_at >= since);
    Ok((!shown).then(|| "its reviewer compares pictures of the real result, and none was shared yet. Share them with share_media as kind \"final\" first. If the worker made none, ask it for them".into()))
}

/// Ask the user which look to build. One card at a time for each worker.
pub(crate) async fn ask(st: &AppState, requester: &str, label: &str, t: &Thread, question: &str, looks: Vec<Look>, recommended: Option<i64>) -> Result<Decision> {
    ensure!(t.visual, "Thread {} isn't graphical work", t.number);
    let p = plan(&st.store, &t.id)?.context("This graphical work began before looks were picked on a card. Use request_visual_signoff")?;
    let last = last_card(&st.store, &t.id)?;
    ensure!(last.as_ref().is_none_or(|d| d.answer.is_some()), "The user still has the last card with this work's looks open. Wait for their answer");
    let least = if matches!(stage(&st.store, &t.id, &p)?, Stage::Again(_) | Stage::Picked { .. }) { 1 } else { FIRST_ROUND };
    ensure!((least..=MOST).contains(&looks.len()), "Show {least} to {MOST} looks. They have to be really different, not one look with other settings");
    let mut images: Vec<String> = vec![];
    for (i, l) in looks.iter().enumerate() {
        ensure!(!l.name.trim().is_empty() && l.name == l.name.trim() && l.name.chars().count() <= 60 && !l.name.contains('\n'), "Give each look a short name of at most 60 characters");
        ensure!(l.note.chars().count() <= 300, "Keep the note of a look to one or two short sentences");
        ensure!(looks[..i].iter().all(|o| !o.name.eq_ignore_ascii_case(&l.name)), "Two looks are called {:?}", l.name);
        ensure!(!l.images.is_empty(), "{:?} has no picture", l.name);
        for id in &l.images {
            let v = st.store.visual(id).ok().filter(|v| v.thread_id.as_deref() == Some(&t.id) && v.kind == "concept");
            ensure!(v.is_some(), "{id:?} isn't a picture of thread {} shared as kind \"concept\". Share it with share_media first and pass the visual ID it returns", t.number);
            ensure!(!images.contains(id), "Each picture belongs to one look: {id} is there twice");
            images.push(id.clone());
        }
        // A clip that doesn't play would leave the user with nothing to judge.
        ensure!(st.store.visual(&l.images[0])?.mime.starts_with("image/"), "The first picture of {:?} has to be a still image. Put a video after it", l.name);
    }
    ensure!(images.len() <= 10, "At most 10 pictures on one card");
    if !matches!(stage(&st.store, &t.id, &p)?, Stage::Picked { .. }) {
        let touched = touched(st, t, p.source.clone()).await?;
        ensure!(touched.is_empty(), "Nothing was asked: this branch already changes {}. Until the user picks, the demo stays apart from the real project, under {OWN}looks/. Take those changes back, commit, and ask again", touched.iter().take(5).cloned().collect::<Vec<_>>().join(", "));
    }
    let names: Vec<String> = looks.iter().map(|l| l.name.clone()).collect();
    let recommended = recommended.filter(|r| (0..names.len() as i64).contains(r));
    let id = uuid::Uuid::new_v4().to_string();
    st.store.conn().execute(
        "INSERT INTO decisions(id,chat_id,project_id,thread_id,asked_by,question,options,recommended,ts,images,looks,looks_for) VALUES(?1,?2,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![id, t.project_id, requester, label, question, serde_json::to_string(&names)?, recommended, now_ms(), serde_json::to_string(&images)?, serde_json::to_string(&looks)?, t.id],
    )?;
    st.store.decision(&id)
}

fn list(dir: &Path, args: &[&str]) -> Result<Vec<String>> {
    Ok(git::git(dir, args)?.split('\0').filter(|f| !f.is_empty()).map(String::from).collect())
}

/// Files of the real project that this worker changed. What `source` already had isn't its doing.
async fn touched(st: &AppState, t: &Thread, source: Option<String>) -> Result<Vec<String>> {
    // In a scratch folder there is no project to keep apart from.
    if t.branch.is_none() && !t.cloud {
        return Ok(vec![]);
    }
    let started = format!("refs/council/review/{}/source", t.id);
    // Committed since the base. Without the source branch, which may be gone, nobody can tell whose those are.
    let own = move |dir: &Path, base: &str, head: &str| -> Result<Vec<String>> {
        let mut files = list(dir, &["diff", "--name-only", "-z", "--no-renames", &format!("{base}...{head}")])?;
        if let Some(source) = &source {
            if git::git(dir, &["fetch", "--quiet", "--no-tags", "origin", &format!("+refs/heads/{source}:{started}")]).is_err() {
                return Ok(vec![]);
            }
            // By file, not by content: main may have changed the same file, and the source may have moved on.
            let theirs = list(dir, &["diff", "--name-only", "-z", "--no-renames", &format!("{base}...{started}")])?;
            files.retain(|f| !theirs.contains(f));
        }
        Ok(files)
    };
    let mut files = if t.cloud {
        let project = st.store.project(&t.project_id)?;
        let repo = project.repo_path.context("The project needs its local repository to read a cloud worker's branch")?;
        let head = super::current_head(st, t).await?;
        tokio::task::block_in_place(|| {
            let base = autopilot::fetch_cloud_commit(Path::new(&repo), t, &head)?;
            own(Path::new(&repo), &base, &head)
        })?
    } else {
        let (Some(wt), Some(base)) = (t.worktree_path.clone(), t.base.clone()) else { bail!("Nothing was asked: thread {} has no worktree, so Council can't tell what it changed", t.number) };
        // On another computer too, where git may take a while to answer.
        tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
            let wt = Path::new(&wt);
            let mut files = own(wt, &base, "HEAD")?;
            files.extend(list(wt, &["diff", "--name-only", "-z", "--no-renames", "HEAD"])?);
            files.extend(list(wt, &["ls-files", "--others", "--exclude-standard", "-z"])?);
            Ok(files)
        }).await?.context("Nothing was asked: Council couldn't read what this worker changed")?
    };
    files.retain(|f| !f.starts_with(OWN));
    files.sort();
    files.dedup();
    Ok(files)
}

/// The user answered a card with looks: what whoever asked is told. None for any other card.
pub(crate) fn answered(st: &AppState, d: &Decision) -> Result<Option<String>> {
    let Some(worker) = d.looks_for.as_deref() else { return Ok(None) };
    let stage = answered_stage(d);
    if let Stage::Picked { look, .. } = &stage {
        st.store.set_visuals_status(&look.images, "approved", None)?;
    }
    let Ok(t) = st.store.thread(worker) else { return Ok(Some(answer_text(&stage))) };
    if d.thread_id == t.id {
        return Ok(Some(answer_text(&stage)));
    }
    super::note(st, &st.sink(), &t.id, &answer_text(&stage));
    Ok(Some(format!("{}\n\nSend thread {} on with message_worker now. Council adds these words of the user's to your message, so don't repeat or reword them.", answer_text(&stage), t.number)))
}

pub(crate) fn told(store: &Store, thread: &str, card: &str) -> Result<()> {
    store.conn().execute("UPDATE worker_looks SET told=?2 WHERE thread_id=?1", [thread, card])?;
    Ok(())
}

/// The user's answer, when the worker hasn't heard it yet, and the card it came from. It goes with the
/// next message, in the user's own words.
pub(crate) fn untold(store: &Store, thread: &str) -> Result<Option<(String, String)>> {
    let Some(p) = plan(store, thread)? else { return Ok(None) };
    Ok(last_card(store, thread)?.filter(|d| d.answer.is_some() && p.told.as_ref() != Some(&d.id)).map(|d| {
        let stage = answered_stage(&d);
        let mut text = answer_text(&stage);
        // A cloud worker's brief is sent only once, before there was a pick.
        if let (Stage::Picked { .. }, Ok(t)) = (&stage, store.thread(thread)) {
            if t.cloud {
                text.push_str(&format!("\n\n{}", building(&stage, true)));
            }
        }
        (text, d.id)
    }))
}

/// What is left to do once there are no looks to make (any more).
fn building(stage: &Stage, in_cloud: bool) -> String {
    let mut s = String::new();
    let picked = matches!(stage, Stage::Picked { .. });
    if let Stage::Picked { look, .. } = stage {
        if !look.note.is_empty() {
            s.push_str(&format!("- You described the look as: {}\n", look.note));
        }
        s.push_str("- Its pictures are the goal. Put pictures of the real project beside them, taken from a similar view, and go on until they match. Carry over what makes the look work, not only its numbers.\n");
    }
    let share = if in_cloud { "commit them under `.council/visuals/`, push, and name their paths in your last message" } else { "commit them under `.council/visuals/` too, and share them with `share_media` as kind \"final\"" };
    s.push_str(&format!("- When it is built, take pictures of the real project, never of the demo: how it was before and how it is now, from the same view. Then {share}. A reviewer compares them with the user's words{} before the user signs off.\n\
        - Measure what it costs in the real project, such as frame time or load time before and after, and report the numbers. If you can't measure it here, say so.\n\
        - Remove `.council/looks/` before you finish.\n", if picked { " and with the pick" } else { "" }));
    s
}

fn quote(text: &str) -> String {
    text.trim().lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")
}

fn answer_text(s: &Stage) -> String {
    match s {
        Stage::Picked { look, change, .. } => {
            let change = change.as_ref().map(|c| format!(" They want this to be different:\n{}\n", quote(c))).unwrap_or_default();
            format!("The user picked the look \"{}\".{change} Build that one in the real project now.", look.name)
        }
        Stage::Again(words) => format!("The user picked none of the looks. They wrote:\n{}\nMake new looks that answer this, and ask again. Don't build anything in the real project yet.", quote(words)),
        _ => String::new(),
    }
}

/// One line for `list_workers`.
pub(crate) fn summary(st: &AppState, t: &Thread) -> Option<String> {
    let p = plan(&st.store, &t.id).ok()??;
    Some(match stage(&st.store, &t.id, &p).ok()? {
        Stage::Tweak(why) => format!("small tweak, no looks: {why}"),
        Stage::Demos => "making looks for the user to pick from. Share their pictures and call request_look_pick when they are ready".into(),
        Stage::Waiting => "waiting for the user to pick a look on the card".into(),
        Stage::Again(_) => "the user wants other looks".into(),
        Stage::Picked { look, .. } => format!("the user picked \"{}\"", look.name),
    })
}

/// How graphical work went before looks were picked on a card, for workers that began then.
const LEGACY: &str = "- Concept first: before building anything, show concept art and ask for the user's sign-off. Build only from an approved concept. When it is built, share the final look, get the code review, then ask for the sign-off of the finished work.\n";

/// What a graphical worker is told about the order of the work and where it stands.
pub(crate) fn brief(st: &AppState, t: &Thread) -> String {
    if !t.visual || t.profile == "read_only" {
        return String::new();
    }
    let Some((p, stage)) = plan(&st.store, &t.id).ok().flatten().and_then(|p| stage(&st.store, &t.id, &p).ok().map(|s| (p, s))) else {
        return format!("\nGraphical work:\n{LEGACY}");
    };
    let mut s = String::from("\nGraphical work (the user judges it by looking at it, and Council enforces this order):\n");
    if !p.words.is_empty() {
        s.push_str("- This is what the user wrote, word for word:\n");
        s.push_str(&p.words.iter().map(|w| quote(w)).collect::<Vec<_>>().join("\n>\n"));
        s.push_str("\n  Judge your work by this, also where the task says less. The task may name one part of the problem. If doing only that leaves what they complain about, fix the cause. You may replace the present approach instead of adjusting it.\n");
    }
    let pick = if t.cloud {
        "commit the pictures under `.council/visuals/`, push, and end your turn. In your last message give each look's name, the path of its pictures and one line on what is good and bad about it, and say which you recommend. The coordinator asks the user, and their pick comes back to you as a message"
    } else {
        "share the pictures with `share_media` as kind \"concept\", call `request_look_pick` with them, and end your turn. Their answer comes back to you as a message"
    };
    let demos = format!(
        "- Find the fault first. Look at real pictures of how it is now, read the code behind it, and name what makes it look wrong. Then ask what makes the real thing look right, which is often not the part that was complained about.\n\
         - Then make a quick demo apart from the real project, such as a small web page with a few of its assets, where you can change a number and see a new picture in seconds. Keep it in `.council/looks/` and change nothing else: until the user has picked, Council refuses to ask them when other files changed.\n\
         - Make at least {FIRST_ROUND} looks that really differ in approach, not one look with other settings. Show each one the way the user will see it: near and far, in light and dark, and with a short video beside the still pictures when movement matters.\n\
         - Look at your own pictures, compare them with what the user wrote, and fix what is wrong. Expect several rounds before they are worth showing.\n\
         - Then {pick}. Don't build it before that.\n");
    match &stage {
        Stage::Demos => s.push_str(&demos),
        Stage::Again(_) => s.push_str(&format!("- {}\n{demos}", answer_text(&stage).replace('\n', "\n  "))),
        Stage::Waiting => s.push_str("- The user has a card with your looks. End your turn: their answer comes as a message. Don't build anything in the real project yet.\n"),
        Stage::Picked { .. } => s.push_str(&format!("- {}\n", answer_text(&stage).replace('\n', "\n  "))),
        Stage::Tweak(why) => s.push_str(&format!("- This counts as a small change, so you don't make looks to pick from: {why}\n  If that wouldn't fix what the user wrote about, stop and say so instead of finishing it.\n")),
    }
    if matches!(stage, Stage::Picked { .. } | Stage::Tweak(_)) {
        s.push_str(&building(&stage, t.cloud));
    }
    s
}

/// Where a reviewer finds a picture. A cloud reviewer has only the repository.
fn place(st: &AppState, v: &Visual, in_cloud: bool) -> String {
    let what = if v.caption.is_empty() { String::new() } else { format!(" ({})", v.caption.replace('\n', " ")) };
    match &v.source {
        Some(at) => format!("`git show '{at}'`{what}"),
        None if in_cloud => format!("not in the repository, so you can't open it{what}"),
        None => format!("{}{what}", crate::visuals::dir(&st.paths.data, &v.project_id).join(&v.file).display()),
    }
}

/// What the reviewer of this work is told besides its code: the user's words, the pick and the pictures.
pub(crate) fn review(st: &AppState, t: &Thread, in_cloud: bool) -> Result<String> {
    let Some(p) = plan(&st.store, &t.id)? else { return Ok(String::new()) };
    let stage = stage(&st.store, &t.id, &p)?;
    let all = st.store.visuals(&t.project_id, Some(&t.id))?;
    let before = |v: &Visual| all.iter().any(|a| a.before_id.as_ref() == Some(&v.id));
    let mut s = String::from("\n\nThis is graphical work. Tests can't tell whether it looks right, so judge its pictures as well as its code. Save each one to a temporary file, open it and look at it. Don't go by captions or by what the worker says.");
    if !p.words.is_empty() {
        s.push_str(&format!("\n\nWhat the user wrote, word for word:\n{}", p.words.iter().map(|w| quote(w)).collect::<Vec<_>>().join("\n>\n")));
    }
    let mut since = 0;
    if let Stage::Picked { look, change, asked_at } = &stage {
        since = *asked_at;
        s.push_str(&format!("\n\nThe user picked the look \"{}\"{}", look.name, if look.note.is_empty() { ".".into() } else { format!(": {}", look.note) }));
        if let Some(c) = change {
            s.push_str(&format!("\nThey want this to be different from its pictures:\n{}", quote(c)));
        }
        s.push_str("\nIts pictures:");
        for id in &look.images {
            s.push_str(&match st.store.visual(id) { Ok(v) => format!("\n- {}", place(st, &v, in_cloud)), Err(_) => "\n- (removed since)".into() });
        }
    }
    s.push_str("\n\nThe real result, newest first:");
    for v in all.iter().filter(|v| v.kind == "final" && v.created_at >= since && !before(v)).take(12) {
        s.push_str(&format!("\n- {}", place(st, v, in_cloud)));
        if let Some(b) = v.before_id.as_deref().and_then(|b| st.store.visual(b).ok()) {
            s.push_str(&format!("\n  before: {}", place(st, &b, in_cloud)));
        }
    }
    s.push_str("\n\nFail the review, and say what you see, when:\n\
        - what the user complained about can still be seen in the real result\n");
    if matches!(stage, Stage::Picked { .. }) {
        s.push_str("- the real result doesn't look like the pick, with the changes they asked for\n");
    }
    s.push_str("- the pictures of the result show a demo instead of the real project, or an older state than this commit in a way that matters\n\
        In your summary describe in a sentence or two what the pictures show. Name every picture you couldn't open, and never say that you compared one you didn't see: that alone is no reason to fail, because the user looks at them too.");
    Ok(s)
}
