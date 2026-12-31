//! Council's own upkeep of a project's board, about once a minute while it is switched on.
use super::*;
use crate::store::Thread;

const EVERY_MS: i64 = 60_000;
const MINUTE: i64 = 60_000;
/// Pull requests asked about in one pass. The rest follow in the next ones.
const PULLS: usize = 12;

/// One pass of the heartbeat, over every project that has it on, or has something that was asked for waiting.
pub(crate) async fn run(st: &Arc<AppState>) {
    let on: Vec<String> = {
        let c = st.store.conn();
        let list = c.prepare("SELECT project_id FROM plan_projects WHERE auto=1
            UNION SELECT project_id FROM plan_cards WHERE (by_name<>'' AND thread_id IS NULL AND (number IS NULL OR labelled=0 OR lane IS NULL)) OR (under IS NOT NULL AND number IS NOT NULL)").and_then(|mut q| q.query_map([], |r| r.get(0))?.collect());
        list.unwrap_or_default()
    };
    for project in on.into_iter().filter(|p| !crate::projects::pause::is(st, p)) {
        let key = format!("plan:{project}");
        let now = now_ms();
        {
            let mut polls = st.claude_polls.lock().unwrap_or_else(|p| p.into_inner());
            if polls.get(&key).is_some_and(|at| now - at < EVERY_MS - 5_000) {
                continue;
            }
            polls.insert(key, now);
        }
        if let Err(e) = keep(st, &project).await {
            eprintln!("council: couldn't keep the plan board up to date: {e:#}");
        }
    }
}

/// One pass over one project. A failure is shown on the board, and the next try waits a little.
pub(super) async fn keep(st: &AppState, project: &str) -> Result<()> {
    let one = lock(project);
    let _one = one.lock().await;
    let keep = kept(st, project)?;
    if !keep.auto {
        // What a person or the coordinator asked for still gets its issue. Nothing else is done.
        let Ok(p) = place(st, project).map(|p| Place { own: true, ..p }) else { return Ok(()) };
        if unfinished(st, &p, |r| (r.thread_id.is_none() || (r.under.is_some() && r.number.is_some())) && !elsewhere(r)).await? {
            changed(st, project);
        }
        return Ok(());
    }
    if keep.retry_at > now_ms() {
        return Ok(());
    }
    let done = pass(st, project, &keep).await;
    // Paused on the way: nothing is wrong, and the rest follows after the resume.
    if done.as_ref().is_err_and(crate::projects::pause::caused) {
        changed(st, project);
        return Ok(());
    }
    let (error, retry) = match &done {
        Ok(_) => (None, 0),
        Err(e) => (Some(format!("Council couldn't update the board. {}", explain(e))), now_ms() + 5 * MINUTE),
    };
    if error != keep.error {
        st.store.conn().execute("UPDATE plan_projects SET error=?2, retry_at=?3 WHERE project_id=?1", params![project, error, retry])?;
        changed(st, project);
    } else if retry > 0 {
        st.store.conn().execute("UPDATE plan_projects SET retry_at=?2 WHERE project_id=?1", params![project, retry])?;
    }
    if done? {
        changed(st, project);
    }
    Ok(())
}

/// What is known about one card in this pass.
struct Due {
    number: i64,
    title: String,
    pull: bool,
}

async fn pass(st: &AppState, project: &str, keep: &Kept) -> Result<bool> {
    let p = Place { own: true, ..place(st, project)? };
    let threads = st.store.threads(Some(project))?;
    let mut moved = adopt(st, &p, keep, &threads)?;
    moved |= unfinished(st, &p, |_| true).await?;
    moved |= outside(st, &p, keep, &threads).await?;
    let rows = super::rows(st, &p)?;
    let b = known(st, &p)?;
    let on_board = |n: i64| b.iter().flat_map(|b| &b.cards).find(|c| c.number == Some(n) && in_repo(c, &p.repo));
    let recent: HashSet<&str> = threads.iter().filter(|t| t.updated_at.or(t.started_at).unwrap_or(0) >= keep.since).map(|t| t.id.as_str()).collect();
    // Cards whose work ended before the switch was turned on stay as they are.
    let everyone = workers(st, project, &rows)?;
    // Who is at work still holds a card, whenever it began.
    let mut open: Open = everyone.iter().filter(|(_, w)| w.iter().any(|w| lanes::going(&w.stage))).map(|(n, _)| (*n, None)).collect();
    let work: Vec<(i64, Vec<Worker>)> = everyone.into_iter().filter(|(_, w)| w.iter().any(|w| recent.contains(w.id.as_str()))).collect();
    let pulls = pulls(st, &work, &rows).await?;

    // What each card's own workers and pull requests say. None: not known yet, so it isn't moved on a guess.
    let mut said: HashMap<i64, Option<(&'static str, String)>> = HashMap::new();
    let mut due: Vec<Due> = vec![];
    for (number, mut workers) in work {
        // An archived worker whose pull request was closed too was given up.
        workers.retain(|w| !w.archived || w.pr_url.as_ref().and_then(|u| pulls.get(u)).is_none_or(|s| s != "CLOSED"));
        if workers.is_empty() {
            continue;
        }
        let list: Vec<lanes::Work> = workers.iter().map(|w| lanes::Work { number: w.number, stage: w.stage.clone(), pr_url: w.pr_url.clone(), read_only: w.read_only }).collect();
        // By its labels, the kind says whether a card can be completed without code.
        let labels = on_board(number).map(|c| &c.labels).or(rows.iter().find(|r| r.number == Some(number)).map(|r| &r.labels));
        let kind = labels.and_then(|l| sorted_labels(l).0);
        let own = lanes::place(&list, &pulls, matches!(kind, Some("Design" | "Writing")));
        if list.iter().any(|w| lanes::unfinished(w, &pulls)) {
            open.insert(number, own.as_ref().map(|o| o.0));
        }
        said.insert(number, own);
        due.push(Due { number, title: workers[0].title.clone(), pull: false });
    }
    let mut from: HashMap<i64, (Option<Outsider>, Vec<lanes::Outside>)> = HashMap::new();
    for o in outsiders(st, &p)? {
        let e = from.entry(o.card.unwrap_or(o.pr.number)).or_default();
        e.1.push(o.pr.clone());
        if o.card.is_none() {
            e.0 = Some(o);
        }
    }
    for (number, (own_card, prs)) in from {
        let workers = said.get(&number).cloned();
        if workers == Some(None) {
            continue;
        }
        if workers.is_none() {
            let title = own_card.as_ref().map(|o| o.title.clone()).or(on_board(number).map(|c| c.title.clone())).or(rows.iter().find(|r| r.number == Some(number)).map(|r| r.title.clone())).unwrap_or_default();
            due.push(Due { number, title, pull: own_card.is_some() });
        }
        let all = lanes::with_outside(workers.flatten(), &prs);
        if open.contains_key(&number) || prs.iter().any(|p| matches!(p.state.as_str(), "OPEN" | "DRAFT")) {
            open.insert(number, all.as_ref().map(|o| o.0));
        }
        said.insert(number, all);
    }

    let cards_in = |b: &Board, rows: &[Row]| inside(b, rows, &p.repo, &lanes::columns(&keep.lanes, &names(b)), &open);
    let unfinished_in = |all: &HashMap<i64, Vec<Option<&'static str>>>, n: i64| all.get(&n).is_some_and(|c| c.iter().any(|l| *l != Some(lanes::DONE)));
    // What people do on GitHub itself counts too, even while nobody looks at the board. A card is moved on what the
    // board said within the last minute, and completed only on what it says now: it may have got a card in it.
    let before = b.as_ref().map(|b| cards_in(b, &rows)).unwrap_or_default();
    let to_move = |n: i64, lane: &str| !rows.iter().any(|r| r.number == Some(n) && (r.seen.as_deref() == Some(lane) || r.retry_at > now_ms()));
    let reopened = rows.iter().any(|r| r.closed == Some(REOPENED) && r.retry_at <= now_ms());
    let mut age = if reopened { 0 } else { 10 * MINUTE };
    for d in &due {
        if let Some(Some((lane, _))) = said.get(&d.number).filter(|_| !unfinished_in(&before, d.number)) {
            if to_move(d.number, lane) {
                age = age.min(if *lane == lanes::DONE { 0 } else { MINUTE });
            }
        }
    }
    let mut board = board_of(st, &p, age).await?;
    let cards = cards_in(&board, &rows);
    moved |= undo_closing(st, &p, &mut board, &rows, &open, &cards).await?;

    let rows = super::rows(st, &p)?;
    let wholes: HashSet<i64> = cards_in(&board, &rows).into_keys().collect();
    due.sort_by_key(|d| d.number);
    for d in due.iter().filter(|d| !wholes.contains(&d.number)) {
        if let Some(Some((lane, reason))) = said.get(&d.number) {
            moved |= settle(st, &p, &mut board, d, lane, reason).await?;
        }
    }
    // After the cards in them, which may just have moved.
    let rows = super::rows(st, &p)?;
    let ready = |board: &Board| -> Vec<(Due, &'static str, String)> {
        let mut all: Vec<_> = cards_in(board, &rows).into_iter().collect();
        all.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        all.into_iter().filter_map(|(number, cards)| {
            let card = |n: Option<i64>| board.cards.iter().find(|c| c.number == n && in_repo(c, &p.repo));
            // Cards that Council never had anything to do with stay as they are.
            let ours = rows.iter().any(|r| r.seen.is_some() && (r.number == Some(number) || parent_of(Some(r), card(r.number)) == Some(number)));
            let title = card(Some(number)).filter(|_| ours)?.title.clone();
            let own = said.get(&number);
            // Somebody who only looked into it holds nothing up.
            let speaks = own.cloned().flatten().filter(|o| o.0 != lanes::PLANNED || open.contains_key(&number));
            let (lane, reason) = lanes::whole(speaks, &cards);
            // Its own work goes on, or isn't known yet.
            (lane != lanes::DONE || !(open.contains_key(&number) || own == Some(&None))).then_some((Due { number, title, pull: false }, lane, reason))
        }).collect()
    };
    let mut wanted = ready(&board);
    let new = |r: &Row, n: i64| r.number == Some(n) && (r.seen.as_deref() == Some(lanes::DONE) || r.retry_at > now_ms());
    if age > 0 && wanted.iter().any(|(d, lane, _)| *lane == lanes::DONE && !rows.iter().any(|r| new(r, d.number))) {
        board = board_of(st, &p, 0).await?;
        wanted = ready(&board);
    }
    for (d, lane, reason) in wanted {
        moved |= settle(st, &p, &mut board, &d, lane, &reason).await?;
    }
    let now = cards_in(&board, &super::rows(st, &p)?);
    moved |= issues(st, &p, &now).await?;
    Ok(moved)
}

/// In `closed`: Council opened the issue in the last pass, after a merge had closed it too early.
const REOPENED: i64 = 3;

/// A pull request that says "Closes #n" closes the issue at its merge, also while others are still at that card or
/// at cards in it. Such an issue is opened again, and its card goes back to where the work stands. One that a person
/// closed stays closed.
async fn undo_closing(st: &AppState, p: &Place, board: &mut Board, rows: &[Row], open: &Open, cards: &HashMap<i64, Vec<Option<&'static str>>>) -> Result<bool> {
    let columns = lanes::columns(&kept(st, &p.project.id)?.lanes, &names(board));
    let mut any = false;
    let mut opened: Vec<&Row> = rows.iter().filter(|r| r.closed == Some(REOPENED) && r.retry_at <= now_ms()).collect();
    for i in 0..board.cards.len() {
        let c = board.cards[i].clone();
        let Some(r) = rows.iter().find(|r| r.number.is_some() && r.number == c.number).filter(|_| c.kind == "issue" && in_repo(&c, &p.repo)) else { continue };
        let number = r.number.context("No issue")?;
        let shut = c.state == "CLOSED";
        if !shut && r.closed == Some(2) {
            st.store.conn().execute("UPDATE plan_cards SET closed=NULL WHERE id=?1", [&r.id])?;
        }
        // Council opened it in the last pass. GitHub's own move to the last column may have come only after that.
        let late = !shut && r.closed == Some(REOPENED);
        let goes_on = open.contains_key(&number) || cards.get(&number).is_some_and(|c| c.iter().any(|l| *l != Some(lanes::DONE)));
        // Council never moved it, or it was completed here, by Council or by hand: `issues` looks after those.
        let leave = !goes_on || r.seen.is_none() || r.lane.as_deref() == Some(lanes::DONE) || !ours(r, &c, cards);
        if r.retry_at > now_ms() || !(late || (shut && !leave && matches!(r.closed, None | Some(REOPENED)))) {
            continue;
        }
        opened.retain(|o| o.id != r.id);
        let done = async {
            if shut && !github::closed_by_code(st, &p.repo, number).await? {
                st.store.conn().execute("UPDATE plan_cards SET closed=2, error=NULL, retry_at=0, tries=0 WHERE id=?1", [&r.id])?;
                return anyhow::Ok(false);
            }
            // GitHub may have moved it to its last column too. It goes back before the issue is opened: while that is
            // closed, a failure here is tried again.
            let back = !leave && stands(Some(r), &c, &columns).0 == Some(lanes::DONE);
            if back {
                let lane = LANES.into_iter().find(|l| r.seen.as_deref() == Some(*l)).unwrap_or(lanes::PROGRESS);
                put(st, p, board, r, if lane == lanes::DONE { lanes::PROGRESS } else { lane }, &r.reason, "Council").await?;
            }
            if shut {
                p.going(st)?;
                github::reopen_issue(st, &p.repo, number).await?;
            }
            st.store.conn().execute("UPDATE plan_cards SET closed=?2, error=NULL, retry_at=0, tries=0 WHERE id=?1", params![r.id, shut.then_some(REOPENED)])?;
            Ok(back || shut)
        };
        match done.await {
            Ok(false) => {}
            Ok(true) => {
                if shut {
                    board.cards[i].state = "OPEN".into();
                    remember(st, &p.project.id, board, &board.cards[i])?;
                    log(st, &p.project.id, Some(number), &c.title, "Issue opened again", "A merge closed it, and there is more to do", "Council")?;
                }
                any = true;
            }
            Err(e) if stops_all(&e) || crate::projects::pause::caused(&e) => return Err(e),
            Err(e) => {
                st.store.conn().execute("UPDATE plan_cards SET tries=tries+1 WHERE id=?1", [&r.id])?;
                failed(st, &r.id, &e);
            }
        }
    }
    // Its work was finished meanwhile, or it left the board: there is nothing to look out for any more.
    for r in opened {
        st.store.conn().execute("UPDATE plan_cards SET closed=NULL WHERE id=?1", [&r.id])?;
    }
    Ok(any)
}

/// Whether Council may close and open its issue: one that it made, a card with cards in it, or one of those.
fn ours(r: &Row, card: &Card, cards: &HashMap<i64, Vec<Option<&'static str>>>) -> bool {
    !r.by.is_empty() || r.number.is_some_and(|n| cards.contains_key(&n)) || parent_of(Some(r), Some(card)).is_some()
}

/// Move one card to where its evidence says, unless that says nothing new.
async fn settle(st: &AppState, p: &Place, b: &mut Board, d: &Due, lane: &'static str, reason: &str) -> Result<bool> {
    let project = &p.project.id;
    let row = rows(st, p)?.into_iter().find(|r| r.number == Some(d.number));
    if let Some(r) = &row {
        // Its own card isn't on the board yet: it goes there first. Or it failed before, and waits for its next try.
        if (!r.by.is_empty() && r.lane.is_none()) || r.retry_at > now_ms() {
            return Ok(false);
        }
        if r.seen.as_deref() == Some(lane) {
            // Still there, for a newer reason. A person's move has none.
            let newer = r.lane.as_deref() == Some(lane) && !r.reason.is_empty() && r.reason != reason;
            if newer {
                st.store.conn().execute("UPDATE plan_cards SET reason=?2, updated_at=?3 WHERE id=?1", params![r.id, reason, now_ms()])?;
            }
            return Ok(newer);
        }
    }
    let row = match row {
        Some(r) => r,
        None => {
            let r = row_of(st, p, d.number, &d.title)?;
            st.store.conn().execute("UPDATE plan_cards SET pull=?2 WHERE id=?1", params![r.id, d.pull])?;
            Row { pull: d.pull, ..r }
        }
    };
    if let Err(e) = put(st, p, b, &row, lane, reason, "Council").await {
        // Something that stops every card is said for the whole board. Otherwise the others go on.
        if stops_all(&e) || crate::projects::pause::caused(&e) {
            return Err(e);
        }
        st.store.conn().execute("UPDATE plan_cards SET tries=tries+1 WHERE id=?1", [&row.id])?;
        failed(st, &row.id, &e);
        let why = explain(&e);
        if row.error.as_ref() != Some(&why) {
            log(st, project, Some(d.number), &row.title, &format!("Couldn't be moved to {}", lanes::name(lane)), &why, "Council")?;
        }
        return Ok(true);
    }
    if lane == lanes::DONE {
        st.store.conn().execute("UPDATE plan_cards SET closed=0 WHERE id=?1 AND pull=0 AND closed IS NULL", [&row.id])?;
        docs::completed(st, project, d.number)?;
    }
    Ok(true)
}

/// Close the issues of cards that Council completed, and open them again when the card goes on. An issue that somebody
/// else wrote stays theirs, unless it is in a card or has cards in it.
async fn issues(st: &AppState, p: &Place, cards: &HashMap<i64, Vec<Option<&'static str>>>) -> Result<bool> {
    let mut any = false;
    for r in rows(st, p)?.into_iter().filter(|r| matches!(r.closed, Some(0 | 1)) && r.retry_at <= now_ms()) {
        let Some(number) = r.number else { continue };
        let done = r.lane.as_deref() == Some(lanes::DONE);
        let set = |closed: Option<i64>| st.store.conn().execute("UPDATE plan_cards SET closed=?2, error=NULL, retry_at=0, tries=0 WHERE id=?1", params![r.id, closed]);
        if r.closed == Some(1) && done {
            continue;
        }
        let card = known(st, p)?.and_then(|b| b.cards.into_iter().find(|c| c.number == Some(number) && in_repo(c, &p.repo)));
        let ours = !r.by.is_empty() || card.as_ref().is_some_and(|c| ours(&r, c, cards));
        // A card came into it after it was completed: the next pass moves it.
        if r.closed == Some(0) && done && cards.get(&number).is_some_and(|c| c.iter().any(|l| *l != Some(lanes::DONE))) {
            continue;
        }
        if r.closed == Some(0) && (!done || !ours) {
            set(None)?;
            continue;
        }
        p.going(st)?;
        let result = if done {
            github::update_issue(st, &p.repo, number, &github::IssueChange { close: true, ..Default::default() }).await
        } else {
            github::reopen_issue(st, &p.repo, number).await
        };
        match result {
            Ok(()) => {
                set(if done { Some(1) } else { None })?;
                if let (Some(b), Some(mut c)) = (known(st, p)?, card) {
                    c.state = if done { "CLOSED" } else { "OPEN" }.into();
                    remember(st, &p.project.id, &b, &c)?;
                }
            }
            Err(e) if stops_all(&e) => return Err(e),
            Err(e) => {
                st.store.conn().execute("UPDATE plan_cards SET tries=tries+1 WHERE id=?1", [&r.id])?;
                failed(st, &r.id, &e);
            }
        }
        any = true;
    }
    Ok(any)
}

/// The card that a pull request's text names, and whether it says that it closes it.
fn names_card(body: &str, known: impl Fn(i64) -> bool) -> Option<(i64, bool)> {
    let words: Vec<String> = body.split_whitespace().map(|w| w.to_lowercase()).collect();
    let mut part = None;
    for (i, w) in words.iter().enumerate().skip(1) {
        let Some(n) = w.strip_prefix('#').map(|n| n.chars().take_while(char::is_ascii_digit).collect::<String>()).and_then(|n| n.parse::<i64>().ok()).filter(|n| known(*n)) else { continue };
        let before = words[i - 1].trim_matches(|c: char| !c.is_alphabetic());
        if ["close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved"].contains(&before) {
            return Some((n, true));
        }
        if before == "of" && i > 1 && words[i - 2].ends_with("part") {
            part = part.or(Some((n, false)));
        }
    }
    part
}

/// Read the pull requests that nobody here made. Open ones, and those merged since the last look, so that what was
/// merged before Council kept this board stays out of it.
async fn outside(st: &AppState, p: &Place, keep: &Kept, threads: &[Thread]) -> Result<bool> {
    let now = now_ms();
    if now - keep.outside_at < 2 * MINUTE - 5_000 {
        return Ok(false);
    }
    let (project, repo) = (&p.project.id, &p.repo);
    let read = async {
        let mut all = github::pulls(st, repo, "open", 200).await?;
        all.extend(github::pulls(st, repo, "merged", 50).await?);
        anyhow::Ok(all)
    };
    let all = match read.await {
        Ok(all) => all,
        Err(e) if stops_all(&e) => return Err(e),
        Err(e) => {
            eprintln!("council: couldn't read the pull requests for the plan board: {e:#}");
            return Ok(false);
        }
    };
    let mut before: HashMap<i64, (String, String)> = {
        let c = st.store.conn();
        let mut q = c.prepare("SELECT number, state, url FROM plan_outside WHERE project_id=?1 AND repo=?2")?;
        let v = q.query_map(params![project, repo], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect::<rusqlite::Result<_>>()?;
        v
    };
    let rows = rows(st, p)?;
    let board = known(st, p)?;
    let is_card = |n: i64| rows.iter().any(|r| r.number == Some(n) && !r.pull) || board.iter().flat_map(|b| &b.cards).any(|c| c.kind == "issue" && c.number == Some(n) && in_repo(c, repo));
    // A few minutes over, because GitHub's clock isn't this one's.
    let from = keep.since.max(keep.outside_at - 10 * MINUTE);
    let mut any = false;
    for pr in all {
        let old = before.remove(&pr.number);
        let workers = threads.iter().any(|t| t.pr_url.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(&pr.url)) || t.branch.as_deref() == Some(pr.branch.as_str()));
        if pr.foreign || workers || (old.is_none() && pr.state == "MERGED" && (keep.outside_at == 0 || millis(&pr.merged_at) < from)) {
            continue;
        }
        let card = names_card(&pr.body, is_card);
        any |= st.store.conn().execute("INSERT INTO plan_outside(project_id,repo,number,url,title,state,card,whole) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
            ON CONFLICT(project_id,repo,number) DO UPDATE SET title=excluded.title, state=excluded.state, card=excluded.card, whole=excluded.whole
            WHERE title<>excluded.title OR state<>excluded.state OR card IS NOT excluded.card OR whole<>excluded.whole",
            params![project, repo, pr.number, pr.url, pr.title, pr.state, card.map(|c| c.0), card.is_some_and(|c| c.1)])? > 0;
    }
    // No longer open, and not among the newest merged ones.
    let mut rest: Vec<_> = before.into_iter().filter(|(_, (state, _))| matches!(state.as_str(), "OPEN" | "DRAFT")).collect();
    rest.sort();
    for (number, (_, url)) in rest.into_iter().take(PULLS) {
        match github::pr_state(st, &url).await {
            Ok(s) if matches!(s.state.as_str(), "MERGED" | "CLOSED") => any |= st.store.conn().execute("UPDATE plan_outside SET state=?4 WHERE project_id=?1 AND repo=?2 AND number=?3", params![project, repo, number, s.state])? > 0,
            Ok(_) => {}
            Err(e) if stops_all(&e) => return Err(e),
            Err(e) => eprintln!("council: couldn't read {url} for the plan board: {e:#}"),
        }
    }
    st.store.conn().execute("UPDATE plan_projects SET outside_at=?2 WHERE project_id=?1", params![project, now])?;
    Ok(any)
}

/// On a board that the project used before. What was completed there stays there.
fn elsewhere(r: &Row) -> bool {
    r.column.is_none() && r.number.is_some() && r.lane.as_deref().is_some_and(|l| l != lanes::DONE)
}

/// Whether the next card would fail in the same way: the sign-in, the board itself or the connection.
fn stops_all(e: &anyhow::Error) -> bool {
    let text = format!("{e:#}").to_lowercase();
    [github::TOO_LONG, "scope", "resource not accessible", "rate limit", "http 401", "auth login", "no column", "error connecting", "could not resolve host", "timed out"].iter().any(|w| text.contains(w))
}

/// Go on with the cards that aren't fully on GitHub yet and are due for another try.
async fn unfinished(st: &AppState, p: &Place, which: impl Fn(&Row) -> bool) -> Result<bool> {
    let mut any = false;
    for r in rows(st, p)? {
        let new = !r.by.is_empty() && (r.number.is_none() || !r.labelled || r.lane.is_none());
        let nests = r.under.is_some() && r.number.is_some();
        if (new || nests || elsewhere(&r)) && r.retry_at <= now_ms() && which(&r) {
            p.going(st)?;
            make(st, p, &r.id).await;
            any = true;
        }
    }
    Ok(any)
}

/// Cards for work that started without one. Only its title goes to GitHub.
fn adopt(st: &AppState, p: &Place, keep: &Kept, threads: &[Thread]) -> Result<bool> {
    let tasks = dashboard::for_project(st, &p.project.id)?.tasks;
    let mut own = vec![];
    for t in threads.iter().filter(|t| t.kind == "worker" && t.issue.is_none() && t.profile != "read_only" && !is_review(t)) {
        // A part of a deliverable belongs to its owner's card.
        if crate::projects::delivery::part(&st.store, &t.id)?.is_none() {
            own.push(t);
        }
    }
    let c = st.store.conn();
    let mut any = false;
    for t in own {
        // Work from before is left alone, and so is what already ended when Council first saw it.
        let new = t.started_at.or(t.updated_at).unwrap_or(0) >= keep.since;
        if !new || !tasks.iter().any(|x| x.id == t.id && !x.archived && x.review_of.is_none() && x.stage != "done") {
            continue;
        }
        let title: String = t.title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
        let labels: Vec<&str> = if t.visual { vec!["art"] } else { vec![] };
        any |= c.execute("INSERT OR IGNORE INTO plan_cards(id,project_id,repo,title,labels,labelled,thread_id,by_name,why,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'Council',?8,?9,?9)",
            params![uuid::Uuid::new_v4().to_string(), p.project.id, p.repo, title, serde_json::to_string(&labels)?, labels.is_empty(), t.id, format!("T{} was started without a card", t.number), now_ms()])? > 0;
    }
    Ok(any)
}

fn mark(id: &str) -> String {
    format!("<!-- council-card {id} -->")
}

/// Bring one planned card to GitHub: its issue, its labels, its place on the board. Each step that worked is
/// kept, so that a later try goes on from there and never makes a second issue.
pub(super) async fn make(st: &AppState, p: &Place, id: &str) {
    if let Err(e) = steps(st, p, id).await.or_else(|e| if crate::projects::pause::caused(&e) { Ok(()) } else { Err(e) }) {
        failed(st, id, &e);
    }
}

/// Keep why a card failed, and when it is tried again: after 1, 2, 4 … minutes, at most about half an hour.
fn failed(st: &AppState, id: &str, e: &anyhow::Error) {
    let c = st.store.conn();
    let tries: i64 = c.query_row("SELECT tries FROM plan_cards WHERE id=?1", [id], |r| r.get(0)).unwrap_or(1);
    let _ = c.execute("UPDATE plan_cards SET error=?2, retry_at=?3 WHERE id=?1", params![id, explain(e), now_ms() + (MINUTE << tries.clamp(1, 6).saturating_sub(1))]);
}

/// Put what was asked for into the row that already has its issue.
fn merge(st: &AppState, r: &Row, into: &str) -> Result<()> {
    let mut c = st.store.conn();
    let tx = c.transaction()?;
    tx.execute("DELETE FROM plan_cards WHERE id=?1", [&r.id])?;
    tx.execute("UPDATE plan_cards SET body=?2, labels=?3, labelled=?4, by_name=?5, why=?6, thread_id=coalesce(thread_id,?7), part_id=coalesce(part_id,?8), under=coalesce(?9,under) WHERE id=?1",
        params![into, r.body, serde_json::to_string(&r.labels)?, r.labelled, r.by, r.why, r.thread_id, r.part, r.under])?;
    tx.commit()?;
    Ok(())
}

async fn steps(st: &AppState, p: &Place, id: &str) -> Result<()> {
    let project = &p.project.id;
    let read = || -> Result<Row> { rows(st, p)?.into_iter().find(|r| r.id == id).context("The card is gone") };
    let r = read()?;
    // Counted before GitHub is asked: an answer that got lost must not lead to a second issue.
    st.store.conn().execute("UPDATE plan_cards SET tries=tries+1 WHERE id=?1", [id])?;
    if r.number.is_none() {
        let found = if r.tries > 0 { github::find_marked(st, &p.repo, &mark(id)).await? } else { None };
        let number = match found {
            Some(n) => n,
            None => {
                let body = if r.body.is_empty() { mark(id) } else { format!("{}\n\n{}", r.body, mark(id)) };
                p.going(st)?;
                let url = github::create_issue(st, &p.repo, &r.title, &body).await?;
                url.rsplit('/').next().and_then(|n| n.parse().ok()).with_context(|| format!("GitHub answered {url:?} instead of the new issue's address"))?
            }
        };
        // Someone moved or tagged the issue before Council learned its number: that row has it already.
        if let Some(other) = rows(st, p)?.into_iter().find(|x| x.number == Some(number)) {
            merge(st, &r, &other.id)?;
            return Box::pin(steps(st, p, &other.id)).await;
        }
        let c = st.store.conn();
        c.execute("UPDATE plan_cards SET number=?2 WHERE id=?1", params![id, number])?;
        // Docs that its worker wrote before there was a number.
        c.execute("INSERT OR IGNORE INTO plan_doc_cards(artifact_id,number) SELECT d.artifact_id, ?3 FROM plan_docs d JOIN artifacts a ON a.id=d.artifact_id
            WHERE d.project_id=?1 AND a.source_kind='thread' AND a.source_id=?2", params![project, r.thread_id, number])?;
    }
    let r = read()?;
    let number = r.number.context("No issue")?;
    let mut b = board_of(st, p, 2 * MINUTE).await?;
    if r.lane.is_none() && !r.by.is_empty() {
        put(st, p, &mut b, &r, lanes::PLANNED, &r.why, &r.by).await?;
    } else if elsewhere(&r) {
        // The project uses another board now. It goes there as it stood, a person's move included.
        let lane = LANES.into_iter().find(|l| r.lane.as_deref() == Some(*l)).context("Unknown lane")?;
        put(st, p, &mut b, &r, lane, &r.reason, "Council").await?;
        st.store.conn().execute("UPDATE plan_cards SET seen=?2 WHERE id=?1", params![id, r.seen])?;
    }
    if !r.labelled {
        p.going(st)?;
        github::update_issue(st, &p.repo, number, &github::IssueChange { add_labels: r.labels.clone(), ..Default::default() }).await?;
        if let Some(c) = b.cards.iter_mut().find(|c| c.number == Some(number) && in_repo(c, &p.repo)) {
            for l in &r.labels {
                if !c.labels.iter().any(|x| x.eq_ignore_ascii_case(l)) {
                    c.labels.push(l.clone());
                }
            }
            let c = c.clone();
            remember(st, project, &b, &c)?;
        }
        st.store.conn().execute("UPDATE plan_cards SET labelled=1 WHERE id=?1", [id])?;
    }
    if let Some(under) = r.under {
        p.going(st)?;
        github::add_sub_issue(st, &p.repo, under, number, r.tries > 1).await?;
        if let Some(c) = b.cards.iter_mut().find(|c| c.number == Some(number) && in_repo(c, &p.repo)) {
            c.parent = Some(under);
            let c = c.clone();
            remember(st, project, &b, &c)?;
        }
        st.store.conn().execute("UPDATE plan_cards SET under=NULL WHERE id=?1", [id])?;
    }
    st.store.conn().execute("UPDATE plan_cards SET error=NULL, retry_at=0, tries=0 WHERE id=?1", [id])?;
    Ok(())
}

/// Put a card in a lane on GitHub's board, and write down why.
async fn put(st: &AppState, p: &Place, b: &mut Board, r: &Row, lane: &'static str, reason: &str, by: &str) -> Result<()> {
    let project = &p.project.id;
    let number = r.number.context("No issue")?;
    let columns = lanes::columns(&kept(st, project)?.lanes, &names(b));
    let at = match b.cards.iter().position(|c| c.number == Some(number) && in_repo(c, &p.repo)) {
        Some(i) => i,
        None => {
            let url = format!("https://github.com/{}/{}/{number}", p.repo, if r.pull { "pull" } else { "issues" });
            p.going(st)?;
            let id = board::add(st, b, &url).await?;
            ensure!(!id.is_empty(), "GitHub didn't put it on the board");
            b.cards.push(Card { id, kind: if r.pull { "pull_request" } else { "issue" }.into(), number: Some(number), title: r.title.clone(), state: "OPEN".into(), url: Some(url), repo: Some(p.repo.clone()), assignees: vec![], labels: vec![], status: None, parent: None, updated_at: String::new() });
            remember(st, project, b, b.cards.last().unwrap())?;
            b.cards.len() - 1
        }
    };
    let card = &b.cards[at];
    let (id, title) = (card.id.clone(), card.title.clone());
    let from = stands(Some(r), card, &columns).0;
    // Already in a column of that lane, by GitHub's own automation or by a person: it stays there.
    let column = match card.status.clone().filter(|s| lanes::lane_of(&columns, s) == Some(lane)) {
        Some(s) => Some(s),
        None => {
            // A board without a column for Testing keeps the card where work in progress is.
            let to = columns[lane].clone().or_else(|| columns[lanes::PROGRESS].clone().filter(|_| lane == lanes::TESTING))
                .with_context(|| format!("The board on GitHub has no column for {}", lanes::name(lane)))?;
            if card.status.as_deref() != Some(to.as_str()) {
                p.going(st)?;
                board::set_status(st, b, &id, &to).await?;
                b.cards[at].status = Some(to.clone());
                remember(st, project, b, &b.cards[at])?;
            }
            Some(to)
        }
    };
    st.store.conn().execute("UPDATE plan_cards SET seen=?2, lane=?2, board=?6, board_column=?3, reason=?4, updated_at=?5, error=NULL, retry_at=0 WHERE id=?1", params![r.id, lane, column, reason, now_ms(), p.key()])?;
    if r.lane.is_none() && (!r.by.is_empty() || (r.pull && from.is_none())) {
        let tags = if r.labels.is_empty() { String::new() } else { format!(", tagged {}", r.labels.join(", ")) };
        log(st, project, Some(number), &title, &format!("Added to {}{tags}", lanes::name(lane)), reason, by)?;
    } else if from != Some(lane) && !(r.column.is_none() && r.lane.as_deref() == Some(lane)) {
        log(st, project, Some(number), &title, &format!("{} → {}", lanes::name(from.unwrap_or("")), lanes::name(lane)), reason, by)?;
    }
    Ok(())
}

/// What became of the workers' pull requests. A merge is final. The others are asked again now and then.
async fn pulls(st: &AppState, work: &[(i64, Vec<Worker>)], rows: &[Row]) -> Result<HashMap<String, String>> {
    let mut known: HashMap<String, (String, i64)> = {
        let c = st.store.conn();
        let mut q = c.prepare("SELECT url, state, checked_at FROM plan_pulls")?;
        let v = q.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect::<rusqlite::Result<_>>()?;
        v
    };
    let now = now_ms();
    let mut due: Vec<(i64, &str)> = work.iter().flat_map(|(n, w)| {
        let done = rows.iter().any(|r| r.number == Some(*n) && r.seen.as_deref() == Some(lanes::DONE));
        w.iter().filter_map(|w| w.pr_url.as_deref()).map(move |u| (done, u))
    }).filter_map(|(done, url)| match known.get(url) {
        None => Some((0, url)),
        Some((state, at)) if state != "MERGED" && now - at >= if done || state == "CLOSED" { 30 * MINUTE } else { 2 * MINUTE } => Some((*at, url)),
        _ => None,
    }).collect();
    due.sort();
    due.dedup();
    for (_, url) in due.into_iter().take(PULLS) {
        // One that can't be read stays unknown, so its card isn't moved on a guess.
        let state = match github::pr_state(st, url).await {
            Ok(s) if !s.state.is_empty() => s.state,
            Ok(_) => String::new(),
            Err(e) if format!("{e:#}").contains(github::TOO_LONG) => bail!(e),
            Err(e) => {
                eprintln!("council: couldn't read {url} for the plan board: {e:#}");
                String::new()
            }
        };
        // Asked, without an answer: the last one still holds, and the others get their turn first.
        let state = if state.is_empty() { known.get(url).map(|k| k.0.clone()).unwrap_or_default() } else { state };
        st.store.conn().execute("INSERT OR REPLACE INTO plan_pulls(url,state,checked_at) VALUES(?1,?2,?3)", params![url, state, now])?;
        known.insert(url.to_string(), (state, now));
    }
    Ok(known.into_iter().filter(|(_, (s, _))| !s.is_empty()).map(|(u, (s, _))| (u, s)).collect())
}
