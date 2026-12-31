//! From what happened to a lane. Pure: nothing here reads or writes anything.
//!
//! The four lanes are only a view. A task's state stays where it is kept: in the worker, its reviews and
//! its pull request on GitHub.
use std::collections::{BTreeMap, HashMap};

pub const PLANNED: &str = "planned";
pub const PROGRESS: &str = "progress";
pub const TESTING: &str = "testing";
pub const DONE: &str = "done";
pub const LANES: [&str; 4] = [PLANNED, PROGRESS, TESTING, DONE];

/// Which column of the board each lane uses. A lane without one is still shown in Council.
pub type Columns = BTreeMap<String, Option<String>>;

pub fn name(lane: &str) -> &'static str {
    match lane { PLANNED => "Planned", PROGRESS => "In progress", TESTING => "Testing", DONE => "Completed", _ => "Not sorted" }
}

/// The lane a column's name speaks of.
pub fn guess(column: &str) -> Option<&'static str> {
    let lower = column.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let has = |starts: &[&str]| words.iter().any(|w| starts.iter().any(|s| w.starts_with(s)));
    if has(&["test", "review", "qa", "verif", "playtest"]) {
        Some(TESTING)
    } else if has(&["done", "complete", "merged", "closed", "finished", "shipped", "released"]) {
        Some(DONE)
    } else if has(&["progress", "doing", "working", "active", "building", "develop"]) {
        Some(PROGRESS)
    } else if has(&["todo", "backlog", "plan", "ready", "next", "icebox", "idea", "triage", "new"]) || lower.contains("to do") {
        Some(PLANNED)
    } else {
        None
    }
}

/// What a person chose, and the first fitting column for the rest.
pub fn columns(saved: &Columns, board: &[String]) -> Columns {
    LANES.iter().map(|l| {
        let kept = match saved.get(*l) {
            Some(None) => Some(None),
            Some(Some(c)) => board.iter().find(|b| b.eq_ignore_ascii_case(c)).map(|b| Some(b.clone())),
            None => None,
        };
        (l.to_string(), kept.unwrap_or_else(|| board.iter().find(|b| guess(b) == Some(*l)).cloned()))
    }).collect()
}

/// The lane a card in this column is shown in.
pub fn lane_of(columns: &Columns, column: &str) -> Option<&'static str> {
    LANES.iter().find(|l| columns.get(**l).and_then(|c| c.as_deref()).is_some_and(|c| c.eq_ignore_ascii_case(column))).copied().or_else(|| guess(column))
}

/// One worker of a card.
#[derive(Debug, Clone)]
pub struct Work {
    pub number: i64,
    /// From `orchestration::dashboard`, the one place that knows where a worker stands.
    pub stage: String,
    pub pr_url: Option<String>,
    /// It can look and answer, but not change any files.
    pub read_only: bool,
}

/// Work that goes on, or would if something were given to it.
fn active(stage: &str) -> bool {
    matches!(stage, "running" | "correcting" | "needs_you" | "limited")
}

fn pull_number(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or_default()
}

/// Where one worker's part stands, and why. None: GitHub hasn't said yet what became of its pull request.
fn part(w: &Work, pulls: &HashMap<String, String>) -> Option<(&'static str, String)> {
    let t = format!("T{}", w.number);
    if let Some(url) = &w.pr_url {
        let pr = format!("Pull request {}", pull_number(url));
        match pulls.get(url).map(String::as_str) {
            // Given more to do after the merge, it is at work again.
            Some("MERGED") if !active(&w.stage) => return Some((DONE, format!("{pr} was merged"))),
            Some("CLOSED") if !active(&w.stage) && !matches!(w.stage.as_str(), "ready" | "blocked") =>
                return Some((PROGRESS, format!("{pr} was closed without being merged"))),
            Some(_) => {}
            None => return None,
        }
        // The worker ended its part, and only the merge is missing.
        if matches!(w.stage.as_str(), "verified" | "done") {
            return Some((TESTING, format!("{}{pr} isn't merged yet", if w.stage == "verified" { "The review passed. " } else { "" })));
        }
    }
    Some(match w.stage.as_str() {
        "ready" => (PLANNED, format!("{t} is ready to start")),
        "blocked" => (PLANNED, format!("{t} waits for other work")),
        "running" => (PROGRESS, format!("{t} is working on it")),
        "correcting" | "review_failed" => (PROGRESS, format!("The review of {t}'s work asked for changes")),
        "needs_you" => (PROGRESS, format!("{t} needs an answer")),
        "limited" => (PROGRESS, format!("{t} ran out of usage")),
        "failed" => (PROGRESS, format!("{t} failed")),
        "stopped" => (PROGRESS, format!("{t} was stopped")),
        "awaiting_review" => (TESTING, format!("{t}'s work waits for its review")),
        "in_review" => (TESTING, format!("{t}'s work is being reviewed")),
        "verified" => (TESTING, format!("The review of {t}'s work passed. It has no pull request yet")),
        "unreviewed" => (TESTING, format!("{t} finished, and nobody has reviewed its work")),
        "finished" => (DONE, format!("{t} finished. There was no code to merge")),
        // Closed by a person or the coordinator. That alone doesn't say that the work was accepted.
        "done" => (PROGRESS, format!("{t} was closed, and no pull request of it was merged")),
        _ => return None,
    })
}

/// Whether a worker is still at it, or will be. One that came to nothing, or whose work was merged, isn't.
pub fn unfinished(w: &Work, pulls: &HashMap<String, String>) -> bool {
    if active(&w.stage) || waits(&w.stage) {
        return true;
    }
    match part(w, pulls) {
        // Nobody knows yet what became of its pull request.
        None => w.pr_url.is_some(),
        Some((TESTING, _)) => true,
        Some((PROGRESS, _)) => w.stage == "review_failed" && w.pr_url.as_ref().is_none_or(|u| pulls.get(u).is_some_and(|s| s != "CLOSED")),
        Some(_) => false,
    }
}

/// It hasn't started.
fn waits(stage: &str) -> bool {
    matches!(stage, "ready" | "blocked")
}

/// The same for work from before Council kept the board. What became of its pull requests isn't asked.
pub fn going(stage: &str) -> bool {
    active(stage) || waits(stage) || matches!(stage, "awaiting_review" | "in_review")
}

/// Where a card stands, from all of its workers. None: no workers, or not known yet. `words` is whether the card
/// asks only for words, such as a design. Otherwise a worker that only looked into it has built nothing.
pub fn place(work: &[Work], pulls: &HashMap<String, String>, words: bool) -> Option<(&'static str, String)> {
    let (looked, work): (Vec<&Work>, Vec<&Work>) = work.iter().partition(|w| w.read_only && w.pr_url.is_none() && (w.stage == "done" || (w.stage == "finished" && !words)));
    if work.is_empty() {
        let w = looked.iter().filter(|w| w.stage == "finished").max_by_key(|w| w.number)?;
        return Some((PLANNED, format!("T{} looked into it. Nothing has been built yet", w.number)));
    }
    let last = work.iter().map(|w| w.number).max()?;
    let mut parts = vec![];
    for w in work {
        let p = part(w, pulls)?;
        // A later worker took over from one that came to nothing.
        let nothing = matches!(w.stage.as_str(), "failed" | "stopped") || (w.stage == "done" && p.0 == PROGRESS);
        if !(nothing && w.number < last) {
            parts.push((w.number, p));
        }
    }
    parts.sort_by_key(|p| std::cmp::Reverse(p.0));
    let newest = |lane: &str| parts.iter().find(|p| p.1.0 == lane).map(|p| p.1.clone());
    let done = parts.iter().filter(|p| p.1.0 == DONE).count();
    if let Some(p) = newest(PROGRESS).or_else(|| newest(TESTING)) {
        return Some(p);
    }
    match newest(PLANNED) {
        Some((_, why)) if done > 0 => Some((PROGRESS, format!("{done} of {} parts {} finished. {why}", parts.len(), if done == 1 { "is" } else { "are" }))),
        Some(p) => Some(p),
        None => newest(DONE),
    }
}

/// A pull request that no worker of Council made.
#[derive(Debug, Clone)]
pub struct Outside {
    pub number: i64,
    /// OPEN | DRAFT | MERGED | CLOSED
    pub state: String,
    /// It says that it closes the card, or it is the card. Otherwise it is only a part of it.
    pub whole: bool,
}

/// Where a card stands with the pull requests from outside too. `own` is what its workers say, if it has any.
pub fn with_outside(own: Option<(&'static str, String)>, prs: &[Outside]) -> Option<(&'static str, String)> {
    let mut all: Vec<(&'static str, String)> = prs.iter().filter_map(|p| {
        let pr = format!("Pull request {}", p.number);
        match p.state.as_str() {
            "OPEN" => Some((TESTING, format!("{pr} isn't merged yet"))),
            "DRAFT" => Some((PROGRESS, format!("{pr} is still a draft"))),
            "MERGED" if p.whole => Some((DONE, format!("{pr} was merged"))),
            _ => None,
        }
    }).collect();
    // Nobody has built anything for it here, but somebody did elsewhere.
    all.extend(own.clone().filter(|o| all.is_empty() || o.0 != PLANNED));
    for lane in [PROGRESS, TESTING, PLANNED, DONE] {
        if let Some(p) = all.iter().find(|p| p.0 == lane) {
            return Some(p.clone());
        }
    }
    // Only a part of it was merged, or it came to nothing. Neither completes it.
    prs.iter().max_by_key(|p| p.number).map(|p| (PROGRESS, if p.state == "MERGED" { format!("Pull request {}, a part of it, was merged", p.number) } else { format!("Pull request {} was closed without being merged", p.number) }))
}

/// Where a card stands that has cards in it. It is completed when all of them are, and never before. `own` is
/// what its own workers say, unless they only looked into it. `cards` holds the lane of each card in it. None: not known, so not completed.
pub fn whole(own: Option<(&'static str, String)>, cards: &[Option<&'static str>]) -> (&'static str, String) {
    let all = cards.len();
    let done = cards.iter().filter(|c| **c == Some(DONE)).count();
    if done == all {
        let every = if all == 1 { "The card in it is completed".to_string() } else { format!("All {all} cards in it are completed") };
        return match own {
            // Such as the worker that puts the pieces together.
            Some((PLANNED, why)) => (PROGRESS, format!("{every}. {why}")),
            Some(o) if o.0 != DONE => o,
            _ => (DONE, every),
        };
    }
    let waiting = own.as_ref().is_some_and(|o| o.0 == PLANNED);
    let own = own.filter(|o| o.0 != PLANNED);
    if let Some(o) = own.clone().filter(|o| o.0 == PROGRESS) {
        return o;
    }
    let said = format!("{done} of {all} {} in it {} completed", if all == 1 { "card" } else { "cards" }, if done == 1 { "is" } else { "are" });
    let rest = |lane: &str| cards.iter().filter(|c| **c != Some(DONE)).all(|c| c.unwrap_or(PLANNED) == lane);
    (if rest(TESTING) && !waiting { TESTING } else if rest(PLANNED) && done == 0 && own.is_none() { PLANNED } else { PROGRESS }, said)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(number: i64, stage: &str, pr: Option<i64>) -> Work {
        Work { read_only: false, number, stage: stage.into(), pr_url: pr.map(|n| format!("https://github.com/X/H/pull/{n}")) }
    }
    fn at(work: &[Work], states: &[(i64, &str)]) -> Option<(&'static str, String)> {
        place(work, &states.iter().map(|(n, s)| (format!("https://github.com/X/H/pull/{n}"), s.to_string())).collect(), true)
    }
    fn lane(work: &[Work], states: &[(i64, &str)]) -> Option<&'static str> {
        at(work, states).map(|p| p.0)
    }

    #[test]
    fn columns_by_name() {
        for (c, l) in [("Todo", PLANNED), ("To do", PLANNED), ("📋 Backlog", PLANNED), ("Ready", PLANNED), ("In Progress", PROGRESS), ("In review", TESTING),
            ("Ready for review", TESTING), ("QA", TESTING), ("✅ Done", DONE), ("Shipped", DONE)] {
            assert_eq!(guess(c), Some(l), "{c}");
        }
        assert_eq!(guess("On hold"), None);
        let board = ["Backlog", "Todo", "Doing", "Done"].map(String::from);
        let c = columns(&Columns::new(), &board);
        assert_eq!(c[PLANNED].as_deref(), Some("Backlog"));
        assert_eq!(c[TESTING], None);
        // A choice wins, unless its column is gone.
        let saved = Columns::from([(PLANNED.into(), Some("todo".into())), (DONE.into(), Some("Gone".into())), (PROGRESS.into(), None)]);
        let c = columns(&saved, &board);
        assert_eq!((c[PLANNED].as_deref(), c[DONE].as_deref(), c[PROGRESS].as_deref()), (Some("Todo"), Some("Done"), None));
        assert_eq!(lane_of(&c, "Backlog"), Some(PLANNED));
        let odd = Columns::from([(TESTING.into(), Some("On hold".into()))]);
        assert_eq!(lane_of(&odd, "on hold"), Some(TESTING));
    }

    #[test]
    fn one_worker_from_queue_to_merge() {
        for (stage, l) in [("ready", PLANNED), ("blocked", PLANNED), ("running", PROGRESS), ("correcting", PROGRESS), ("review_failed", PROGRESS), ("needs_you", PROGRESS),
            ("limited", PROGRESS), ("failed", PROGRESS), ("stopped", PROGRESS), ("awaiting_review", TESTING), ("in_review", TESTING), ("verified", TESTING), ("unreviewed", TESTING), ("finished", DONE)] {
            assert_eq!(lane(&[w(1, stage, None)], &[]), Some(l), "{stage}");
        }
        assert_eq!(lane(&[], &[]), None);
        assert_eq!(lane(&[w(1, "something new", None)], &[]), None);
    }

    #[test]
    fn only_a_merge_completes_code() {
        assert_eq!(lane(&[w(1, "done", None)], &[]), Some(PROGRESS), "closed isn't accepted");
        assert_eq!(lane(&[w(1, "done", Some(5))], &[]), None, "not known yet");
        assert_eq!(lane(&[w(1, "done", Some(5))], &[(5, "OPEN")]), Some(TESTING));
        assert_eq!(lane(&[w(1, "verified", Some(5))], &[(5, "OPEN")]), Some(TESTING));
        assert_eq!(lane(&[w(1, "correcting", Some(5))], &[(5, "OPEN")]), Some(PROGRESS));
        assert_eq!(lane(&[w(1, "done", Some(5))], &[(5, "CLOSED")]), Some(PROGRESS));
        assert_eq!(lane(&[w(1, "running", Some(5))], &[(5, "CLOSED")]), Some(PROGRESS));
        assert_eq!(at(&[w(1, "verified", Some(5))], &[(5, "MERGED")]), Some((DONE, "Pull request 5 was merged".into())));
    }

    #[test]
    fn more_work_after_the_merge() {
        assert_eq!(lane(&[w(1, "running", Some(5))], &[(5, "MERGED")]), Some(PROGRESS));
        assert_eq!(lane(&[w(1, "unreviewed", Some(5))], &[(5, "MERGED")]), Some(DONE));
    }

    #[test]
    fn looking_into_it_builds_nothing() {
        let r = |number, stage: &str| Work { read_only: true, ..w(number, stage, None) };
        let code = |work: &[Work]| place(work, &HashMap::from([("https://github.com/X/H/pull/5".to_string(), "MERGED".to_string())]), false).map(|p| p.0);
        assert_eq!(code(&[r(1, "running")]), Some(PROGRESS));
        assert_eq!(code(&[r(1, "finished")]), Some(PLANNED));
        assert_eq!(code(&[r(1, "done")]), None, "it stays where it is");
        assert_eq!(code(&[r(1, "finished"), w(2, "done", Some(5))]), Some(DONE));
        assert_eq!(code(&[w(1, "failed", None), r(2, "finished")]), Some(PROGRESS), "it took nothing over");
        // A design is finished when its worker is, and closing the worker afterwards changes nothing.
        assert_eq!(lane(&[r(1, "finished")], &[]), Some(DONE));
        assert_eq!(lane(&[r(1, "done")], &[]), None);
    }

    #[test]
    fn a_whole_waits_for_every_card_in_it() {
        let (p, w, t, d) = (Some(PLANNED), Some(PROGRESS), Some(TESTING), Some(DONE));
        for (cards, lane) in [(vec![p, p], PLANNED), (vec![p, w], PROGRESS), (vec![d, p], PROGRESS), (vec![t, p], PROGRESS), (vec![t, d], TESTING), (vec![d, None], PROGRESS), (vec![d, d], DONE), (vec![d], DONE)] {
            assert_eq!(whole(None, &cards).0, lane, "{cards:?}");
        }
        assert_eq!(whole(None, &[d, p, d]).1, "2 of 3 cards in it are completed");
        // Its own worker's merge doesn't complete it, and its own unfinished work holds it.
        assert_eq!(whole(Some((DONE, "merged".into())), &[p, p]).0, PROGRESS);
        assert_eq!(whole(Some((TESTING, "in review".into())), &[d, d]), (TESTING, "in review".into()));
        assert_eq!(whole(Some((PLANNED, "T3 is ready to start".into())), &[d]), (PROGRESS, "The card in it is completed. T3 is ready to start".into()));
        assert_eq!(whole(Some((PLANNED, String::new())), &[p]).0, PLANNED);
        assert_eq!(whole(Some((PLANNED, String::new())), &[t]).0, PROGRESS);
    }

    #[test]
    fn who_is_still_at_it() {
        let open = |stage: &str, pr: Option<i64>, state: &str| unfinished(&w(1, stage, pr), &HashMap::from([("https://github.com/X/H/pull/5".to_string(), state.to_string())]));
        for (stage, pr, state, yes) in [("running", None, "", true), ("ready", None, "", true), ("in_review", None, "", true), ("review_failed", None, "", true), ("done", Some(5), "OPEN", true),
            ("running", Some(5), "MERGED", true), ("done", Some(6), "", true), ("done", Some(5), "MERGED", false), ("verified", Some(5), "MERGED", false), ("done", Some(5), "CLOSED", false),
            ("failed", None, "", false), ("stopped", None, "", false), ("done", None, "", false), ("finished", None, "", false)] {
            assert_eq!(open(stage, pr, state), yes, "{stage} {pr:?} {state}");
        }
    }

    #[test]
    fn pull_requests_from_outside() {
        let o = |number, state: &str, whole| Outside { number, state: state.into(), whole };
        let lane = |own: Option<&'static str>, prs: &[Outside]| with_outside(own.map(|l| (l, String::new())), prs).map(|p| p.0);
        assert_eq!(lane(None, &[]), None);
        for (state, whole, l) in [("DRAFT", true, PROGRESS), ("OPEN", true, TESTING), ("MERGED", true, DONE), ("MERGED", false, PROGRESS), ("CLOSED", true, PROGRESS)] {
            assert_eq!(lane(None, &[o(5, state, whole)]), Some(l), "{state} {whole}");
        }
        assert_eq!(lane(Some(PLANNED), &[o(5, "MERGED", true)]), Some(DONE));
        assert_eq!(lane(Some(DONE), &[o(5, "MERGED", false)]), Some(DONE));
        assert_eq!(lane(Some(PROGRESS), &[o(5, "MERGED", true)]), Some(PROGRESS));
        assert_eq!(lane(None, &[o(5, "MERGED", true), o(6, "OPEN", false)]), Some(TESTING));
    }

    #[test]
    fn several_workers() {
        assert_eq!(lane(&[w(1, "done", Some(5)), w(2, "running", None)], &[(5, "MERGED")]), Some(PROGRESS));
        assert_eq!(lane(&[w(1, "in_review", None), w(2, "ready", None)], &[]), Some(TESTING));
        assert_eq!(at(&[w(1, "done", Some(5)), w(2, "ready", None)], &[(5, "MERGED")]), Some((PROGRESS, "1 of 2 parts is finished. T2 is ready to start".into())));
        assert_eq!(lane(&[w(1, "failed", None), w(2, "done", Some(5))], &[(5, "MERGED")]), Some(DONE), "T2 took over");
        assert_eq!(lane(&[w(1, "done", Some(5)), w(2, "failed", None)], &[(5, "MERGED")]), Some(PROGRESS));
        assert_eq!(lane(&[w(1, "running", None), w(2, "done", Some(5))], &[]), None, "one is unknown");
    }
}
