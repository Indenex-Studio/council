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
            UNION SELECT project_id FROM plan_cards WHERE by_name<>'' AND thread_id IS NULL AND (number IS NULL OR labelled=0 OR lane IS NULL)").and_then(|mut q| q.query_map([], |r| r.get(0))?.collect());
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
        if unfinished(st, &p, |r| r.thread_id.is_none() && !elsewhere(r)).await? {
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

async fn pass(st: &AppState, project: &str, keep: &Kept) -> Result<bool> {
    let p = Place { own: true, ..place(st, project)? };
    let threads = st.store.threads(Some(project))?;
    let mut moved = adopt(st, &p, keep, &threads)?;
    moved |= unfinished(st, &p, |_| true).await?;
    let rows = rows(st, &p)?;
    // By its labels, the kind says whether a card can be completed without code.
    let labels: HashMap<i64, Vec<String>> = known(st, &p)?.into_iter().flat_map(|b| b.cards).filter(|c| in_repo(c, &p.repo)).filter_map(|c| Some((c.number?, c.labels))).collect();
    let recent: HashSet<&str> = threads.iter().filter(|t| t.updated_at.or(t.started_at).unwrap_or(0) >= keep.since).map(|t| t.id.as_str()).collect();
    // Cards whose work ended before the switch was turned on stay as they are.
    let work: Vec<(i64, Vec<Worker>)> = workers(st, project, &rows)?.into_iter().filter(|(_, w)| w.iter().any(|w| recent.contains(w.id.as_str()))).collect();
    let pulls = pulls(st, &work, &rows).await?;
    let mut board: Option<Board> = None;
    for (number, workers) in work {
        let list: Vec<lanes::Work> = workers.iter().map(|w| lanes::Work { number: w.number, stage: w.stage.clone(), pr_url: w.pr_url.clone(), read_only: w.read_only }).collect();
        let row = rows.iter().find(|r| r.number == Some(number));
        let kind = labels.get(&number).or(row.map(|r| &r.labels)).and_then(|l| sorted_labels(l).0);
        let Some((lane, reason)) = lanes::place(&list, &pulls, matches!(kind, Some("Design" | "Writing"))) else { continue };
        // Its own card isn't on the board yet: it goes there first.
        if row.is_some_and(|r| !r.by.is_empty() && r.lane.is_none()) {
            continue;
        }
        // It failed before, and waits for its next try.
        if row.is_some_and(|r| r.retry_at > now_ms()) {
            continue;
        }
        if row.is_some_and(|r| r.seen.as_deref() == Some(lane)) {
            // Still there, for a newer reason. A person's move has none.
            let r = row.unwrap();
            if r.lane.as_deref() == Some(lane) && !r.reason.is_empty() && r.reason != reason {
                st.store.conn().execute("UPDATE plan_cards SET reason=?2, updated_at=?3 WHERE id=?1", params![r.id, reason, now_ms()])?;
                moved = true;
            }
            continue;
        }
        if board.is_none() {
            board = Some(board_of(st, &p, MINUTE).await?);
        }
        let title = &workers[0].title;
        let row = match row { Some(r) => r.clone(), None => row_of(st, &p, number, title)? };
        moved = true;
        if let Err(e) = put(st, &p, board.as_mut().unwrap(), &row, lane, &reason, "Council").await {
            // Something that stops every card is said for the whole board. Otherwise the others go on.
            if stops_all(&e) || crate::projects::pause::caused(&e) {
                return Err(e);
            }
            st.store.conn().execute("UPDATE plan_cards SET tries=tries+1 WHERE id=?1", [&row.id])?;
            failed(st, &row.id, &e);
            let why = explain(&e);
            if row.error.as_ref() != Some(&why) {
                log(st, project, Some(number), &row.title, &format!("Couldn't be moved to {}", lanes::name(lane)), &why, "Council")?;
            }
            continue;
        }
        if lane == lanes::DONE {
            docs::completed(st, project, number)?;
        }
    }
    Ok(moved)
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
        if (new || elsewhere(&r)) && r.retry_at <= now_ms() && which(&r) {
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
    tx.execute("UPDATE plan_cards SET body=?2, labels=?3, labelled=?4, by_name=?5, why=?6, thread_id=coalesce(thread_id,?7), part_id=coalesce(part_id,?8) WHERE id=?1",
        params![into, r.body, serde_json::to_string(&r.labels)?, r.labelled, r.by, r.why, r.thread_id, r.part])?;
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
    if r.lane.is_none() {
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
    st.store.conn().execute("UPDATE plan_cards SET error=NULL, retry_at=0, tries=0 WHERE id=?1", [id])?;
    Ok(())
}

/// Put a card in a lane on GitHub's board, and write down why.
async fn put(st: &AppState, p: &Place, b: &mut Board, r: &Row, lane: &'static str, reason: &str, by: &str) -> Result<()> {
    let project = &p.project.id;
    let number = r.number.context("No issue")?;
    let columns = lanes::columns(&kept(st, project)?.lanes, &names(b));
    let at = match b.cards.iter().position(|c| c.kind == "issue" && c.number == Some(number) && in_repo(c, &p.repo)) {
        Some(i) => i,
        None => {
            let url = format!("https://github.com/{}/issues/{number}", p.repo);
            p.going(st)?;
            let id = board::add(st, b, &url).await?;
            ensure!(!id.is_empty(), "GitHub didn't put the issue on the board");
            b.cards.push(Card { id, kind: "issue".into(), number: Some(number), title: r.title.clone(), state: "OPEN".into(), url: Some(url), repo: Some(p.repo.clone()), assignees: vec![], labels: vec![], status: None, updated_at: String::new() });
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
    if r.lane.is_none() && !r.by.is_empty() {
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
