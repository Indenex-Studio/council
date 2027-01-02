//! What happened to the cards in the last while: worked on, completed and pushed. Read only.
//!
//! The work comes from the workers' own timelines. Pushes, merges and closed issues come from GitHub, because a
//! cloud worker pushes without telling Council, and a person can complete a card there.
use super::*;
use serde_json::Value;

/// GitHub's list of pushes is asked for one day.
pub(super) const MOST_MINUTES: i64 = 1440;
const PAGE: usize = 100;

#[derive(Debug, Clone, Serialize)]
pub struct Worked {
    pub at: i64,
    /// T numbers, reviewers included.
    pub workers: Vec<i64>,
    /// The first lines of the last thing a worker said about it. Empty when nobody said anything.
    pub said: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Completed {
    pub at: i64,
    pub why: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Pushed {
    pub at: i64,
    pub times: usize,
    /// The pull request that was merged, if one was.
    pub merged: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Item {
    /// The card on the board. Null for work that has none.
    pub card: Option<String>,
    /// The worker, when there is no card.
    pub thread: Option<String>,
    pub number: Option<i64>,
    pub title: String,
    pub worked: Option<Worked>,
    pub completed: Option<Completed>,
    pub pushed: Option<Pushed>,
    /// The newest of the three.
    pub at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Recent {
    pub since: i64,
    pub until: i64,
    pub items: Vec<Item>,
    /// Work that was started, isn't finished and had nothing happen in this time, however long ago that was.
    pub unfinished: Vec<Item>,
    /// What GitHub couldn't say, in words for the person. The rest still holds.
    pub problem: Option<String>,
}

struct Push {
    branch: String,
    at: i64,
}

#[derive(Default)]
struct Told {
    pushes: Vec<Push>,
    /// Pull request address, its number, when it was merged.
    merged: Vec<(String, i64, i64)>,
    /// Issue, when it was closed as completed.
    closed: Vec<(i64, i64)>,
}

/// A time as GitHub writes it, the other way round from `millis`.
pub(super) fn iso(at: i64) -> String {
    let (day, s) = (at.div_euclid(86_400_000), at.rem_euclid(86_400_000) / 1000);
    // Years counted from March, as in `millis`, in spans of 400 years.
    let z = day + 719_468;
    let (era, of_era) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let m = (5 * of_year + 2) / 153;
    let (d, month) = (of_year - (153 * m + 2) / 5 + 1, if m < 10 { m + 3 } else { m - 9 });
    format!("{:04}-{month:02}-{d:02}T{:02}:{:02}:{:02}Z", year + era * 400 + i64::from(month <= 2), s / 3600, s / 60 % 60, s % 60)
}

/// `more` looks at the first page and says whether there can be more of interest behind it.
async fn list(st: &AppState, path: String, more: impl Fn(&[Value]) -> bool) -> Result<Vec<Value>> {
    let first: Vec<Value> = serde_json::from_str(&github::gh(st, &["api".into(), path.clone()]).await?)?;
    if first.len() < PAGE || !more(&first) {
        return Ok(first);
    }
    // Older versions of `gh` write one list after the other, newer ones a single list.
    let all = github::gh(st, &["api".into(), "--paginate".into(), path]).await?;
    let pages = serde_json::Deserializer::from_str(&all).into_iter::<Vec<Value>>().collect::<serde_json::Result<Vec<_>>>()?;
    Ok(pages.into_iter().flatten().collect())
}

async fn ask(st: &AppState, repo: &str, since: i64) -> Result<Told> {
    let time = |v: &Value| v.as_str().map_or(0, millis);
    let (pushes, closed) = tokio::try_join!(
        // Newest first.
        list(st, format!("repos/{repo}/activity?time_period=day&per_page={PAGE}"), |p| p.last().is_some_and(|p| time(&p["timestamp"]) >= since)),
        list(st, format!("repos/{repo}/issues?state=closed&since={}&per_page={PAGE}", iso(since)), |_| true),
    )?;
    let mut told = Told::default();
    for p in &pushes {
        let at = time(&p["timestamp"]);
        // A new branch that is only a copy of another one also counts: it is how a worker's first push arrives.
        if at >= since && matches!(p["activity_type"].as_str(), Some("push" | "force_push" | "branch_creation")) {
            told.pushes.push(Push { branch: p["ref"].as_str().unwrap_or("").trim_start_matches("refs/heads/").into(), at });
        }
    }
    for i in &closed {
        let Some(number) = i["number"].as_i64() else { continue };
        if let Some(pr) = i.get("pull_request") {
            let at = time(&pr["merged_at"]);
            if at >= since {
                told.merged.push((pr["html_url"].as_str().unwrap_or("").to_lowercase(), number, at));
            }
        } else if time(&i["closed_at"]) >= since && !matches!(i["state_reason"].as_str(), Some("not_planned" | "duplicate")) {
            told.closed.push((number, time(&i["closed_at"])));
        }
    }
    Ok(told)
}

/// The first line with words in it, without Markdown's marks.
fn first_words(text: &str) -> String {
    let line = text.lines().map(|l| l.trim().trim_start_matches(['#', '*', '-', '>', ' ']).replace(['*', '`'], "")).find(|l| l.chars().any(char::is_alphanumeric)).unwrap_or_default();
    let line = line.trim();
    if line.chars().count() <= 220 { line.into() } else { format!("{}…", line.chars().take(219).collect::<String>().trim_end()) }
}

pub async fn get(st: &AppState, project: &str, minutes: i64) -> Result<Recent> {
    let until = now_ms();
    let since = until - minutes.clamp(1, MOST_MINUTES) * 60_000;
    let plan = super::get(st, project, false).await?;
    let repo = st.store.project(project)?.github_repo.filter(|r| !r.trim().is_empty());
    let (told, problem) = match &repo {
        Some(r) if st.settings().github_enabled => match ask(st, r, since).await {
            Ok(t) => (t, None),
            Err(e) => (Told::default(), Some(format!("GitHub couldn't be asked, so pushes, merges and closed issues may be missing. {}", explain(&e)))),
        },
        _ => (Told::default(), Some("GitHub isn't set up for this project, so pushes and merges can't be shown.".into())),
    };

    // What belongs to one card, or to one worker without a card.
    let threads: Vec<_> = st.store.threads(Some(project))?.into_iter().filter(|t| t.kind == "worker").collect();
    let by_id: HashMap<&str, &crate::store::Thread> = threads.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut targets = st.store.review_targets()?;
    // A review on this computer can be missing there. Its round names the worker too.
    targets.extend(crate::projects::delivery::round_targets(&st.store)?);
    let mut card_by_worker: HashMap<&str, usize> = HashMap::new();
    let mut card_by_number: HashMap<i64, usize> = HashMap::new();
    for (i, c) in plan.cards.iter().enumerate() {
        if let Some(n) = c.number {
            card_by_number.insert(n, i);
        }
        for w in &c.workers {
            card_by_worker.insert(&w.id, i);
        }
    }
    let mut items: HashMap<String, Item> = HashMap::new();
    let place = |id: &str| -> Option<(String, Item)> {
        // A review belongs to what it reviews, and a part to the deliverable it is for.
        let (mut at, mut seen) = (by_id.get(id)?.id.clone(), HashSet::new());
        while seen.insert(at.clone()) {
            let up = targets.get(&at).cloned().or_else(|| crate::projects::delivery::part(&st.store, &at).ok().flatten().map(|p| p.owner_id));
            match up.filter(|u| by_id.contains_key(u.as_str())) {
                Some(u) => at = u,
                None => break,
            }
        }
        let t = by_id[at.as_str()];
        let card = t.issue.and_then(|n| card_by_number.get(&n)).or_else(|| card_by_worker.get(t.id.as_str())).map(|i| &plan.cards[*i]);
        Some(match card {
            Some(c) => (c.id.clone(), of_card(c)),
            None => (t.id.clone(), Item { thread: Some(t.id.clone()), title: t.title.clone(), ..Default::default() }),
        })
    };

    // Whose words a card shows now: a worker's before a reviewer's, then the newest.
    let mut words: HashMap<String, (bool, i64)> = HashMap::new();
    for t in &threads {
        let Some((at, said)) = worked(st, t, since)? else { continue };
        let Some((key, blank)) = place(&t.id) else { continue };
        let item = items.entry(key.clone()).or_insert(blank);
        let w = item.worked.get_or_insert(Worked { at: 0, workers: vec![], said: String::new() });
        let rank = (!targets.contains_key(&t.id), at);
        if !said.is_empty() && words.get(&key).map_or(true, |old| rank >= *old) {
            w.said = said;
            words.insert(key, rank);
        }
        w.at = w.at.max(at);
        w.workers.push(t.number);
    }
    for p in &told.pushes {
        // Branches are made for one worker. The newest one has it when it was handed on.
        let Some(t) = threads.iter().rev().find(|t| t.branch.as_deref() == Some(p.branch.as_str()) && !targets.contains_key(&t.id)) else { continue };
        let Some((key, blank)) = place(&t.id) else { continue };
        let pushed = items.entry(key).or_insert(blank).pushed.get_or_insert_with(Default::default);
        pushed.times += 1;
        pushed.at = pushed.at.max(p.at);
    }
    let mut merged_at: HashMap<String, i64> = HashMap::new();
    for (url, number, at) in &told.merged {
        let (key, blank) = match threads.iter().find(|t| t.pr_url.as_deref().is_some_and(|u| u.to_lowercase() == *url)) {
            Some(t) => match place(&t.id) { Some(found) => found, None => continue },
            // Made outside Council.
            None => match plan.cards.iter().find(|c| c.pulls.iter().any(|u| u.to_lowercase() == *url) || (c.kind == "pull_request" && c.number == Some(*number))) {
                Some(c) => (c.id.clone(), of_card(c)),
                None => continue,
            },
        };
        let last = merged_at.entry(key.clone()).or_insert(*at);
        *last = (*last).max(*at);
        let pushed = items.entry(key).or_insert(blank).pushed.get_or_insert_with(Default::default);
        pushed.merged = Some(*number);
        pushed.at = pushed.at.max(*at);
    }
    // Completed, and still completed now.
    let done = |n: i64| card_by_number.get(&n).map(|i| &plan.cards[*i]).filter(|c| c.lane == Some(lanes::DONE));
    let moves = last_moves(st, project)?;
    for (n, m) in &moves {
        let Some(c) = done(*n).filter(|_| m.completed && m.at >= since) else { continue };
        // Council may have noticed a merge long after it happened.
        let at = merged_at.get(&c.id).map_or(m.at, |merged| m.at.min(*merged));
        items.entry(c.id.clone()).or_insert_with(|| of_card(c)).completed = Some(Completed { at, why: m.why.clone() });
    }
    for (n, at) in &told.closed {
        // Council had completed it already, now or long ago. Closing its issue later is only tidying up.
        let Some(c) = done(*n).filter(|_| !moves.get(n).is_some_and(|m| m.completed)) else { continue };
        items.entry(c.id.clone()).or_insert_with(|| of_card(c)).completed = Some(Completed { at: *at, why: "Its issue was closed on GitHub".into() });
    }

    let archived = crate::orchestration::archive::archived(&st.store.conn(), Some(project))?;
    let mut unfinished: HashMap<String, Item> = HashMap::new();
    for t in &threads {
        if matches!(t.status.as_str(), "done" | "queued") || archived.contains(&t.id) || targets.contains_key(&t.id) || t.codex_history_only() {
            continue;
        }
        let Some((key, blank)) = place(&t.id) else { continue };
        if items.contains_key(&key) || plan.cards.iter().any(|c| c.id == key && c.lane == Some(lanes::DONE)) {
            continue;
        }
        let (at, said) = worked(st, t, 0)?.unwrap_or_default();
        let pushed = crate::projects::web_watch::pushed_at(&st.store, &t.id)?.unwrap_or(0);
        let at = at.max(pushed).max(t.started_at.unwrap_or(0));
        let item = unfinished.entry(key).or_insert(blank);
        let w = item.worked.get_or_insert(Worked { at: 0, workers: vec![], said: String::new() });
        if at >= w.at {
            (w.at, w.said) = (at, said);
        }
        w.workers.push(t.number);
        item.at = w.at;
    }
    // One that was only just launched has done nothing yet, and isn't quiet either.
    let mut unfinished: Vec<Item> = unfinished.into_values().filter(|i| i.at < since).collect();
    unfinished.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.title.cmp(&b.title)));

    let mut items: Vec<Item> = items.into_values().collect();
    for i in &mut items {
        i.at = [i.worked.as_ref().map(|w| w.at), i.completed.as_ref().map(|c| c.at), i.pushed.as_ref().map(|p| p.at)].into_iter().flatten().max().unwrap_or(0);
        if let Some(w) = &mut i.worked {
            w.workers.sort();
        }
    }
    items.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.title.cmp(&b.title)));
    Ok(Recent { since, until, items, unfinished, problem })
}

fn of_card(c: &PlanCard) -> Item {
    Item { card: Some(c.id.clone()), number: c.number, title: c.title.clone(), ..Default::default() }
}

struct LastMove {
    completed: bool,
    at: i64,
    why: String,
}

/// The last move of each card. The plan's own list stops at 200 lines, which a busy day fills.
fn last_moves(st: &AppState, project: &str) -> Result<HashMap<i64, LastMove>> {
    let to = format!("→ {}", lanes::name(lanes::DONE));
    let c = st.store.conn();
    let mut q = c.prepare("SELECT number, text, at, why FROM plan_log WHERE id IN (SELECT max(id) FROM plan_log WHERE project_id=?1 AND number IS NOT NULL AND text LIKE '%→%' GROUP BY number)")?;
    let rows = q.query_map([project], |r| Ok((r.get(0)?, LastMove { completed: r.get::<_, String>(1)?.ends_with(&to), at: r.get(2)?, why: r.get(3)? })))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// When this worker last did something in that time, and what it said last. A note of Council's own is no work.
fn worked(st: &AppState, t: &crate::store::Thread, since: i64) -> Result<Option<(i64, String)>> {
    let (at, said): (Option<i64>, Option<(i64, String)>) = {
        let c = st.store.conn();
        (c.query_row("SELECT max(created_at) FROM thread_items WHERE thread_id=?1 AND created_at>=?2 AND kind IN ('assistant','tool')", params![t.id, since], |r| r.get(0))?,
         c.query_row("SELECT created_at, text FROM thread_items WHERE thread_id=?1 AND created_at>=?2 AND kind='assistant' AND trim(text)<>'' ORDER BY created_at DESC, rowid DESC LIMIT 1", params![t.id, since], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    };
    // Council can't read a web session. All it has are the check-ins.
    let report = if t.cloud { crate::projects::web_watch::last_words(&st.store, &t.id)?.filter(|r| r.0 >= since) } else { None };
    let Some(last) = at.max(report.as_ref().map(|r| r.0)) else { return Ok(None) };
    let said = said.into_iter().chain(report).max_by_key(|s| s.0).map(|s| s.1);
    Ok(Some((last, first_words(&said.unwrap_or_default()))))
}
