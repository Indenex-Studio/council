//! What happened to the cards in the last while: worked on, completed and pushed. Read only.
//!
//! The work comes from the workers' own timelines. Pushes, merges and closed issues come from GitHub, because a
//! cloud worker pushes without telling Council, and a person can complete a card there.
use super::*;
use serde_json::Value;

/// GitHub's list of pushes is asked for one day.
const MOST_MINUTES: i64 = 1440;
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
    full: bool,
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

async fn list(st: &AppState, path: String) -> Result<Vec<Value>> {
    Ok(serde_json::from_str(&github::gh(st, &["api".into(), path]).await?)?)
}

async fn ask(st: &AppState, repo: &str, since: i64) -> Result<Told> {
    let (pushes, closed) = tokio::try_join!(
        list(st, format!("repos/{repo}/activity?time_period=day&per_page={PAGE}")),
        list(st, format!("repos/{repo}/issues?state=closed&since={}&per_page={PAGE}", iso(since))),
    )?;
    let time = |v: &Value| v.as_str().map_or(0, millis);
    let mut told = Told { full: closed.len() >= PAGE || (pushes.len() >= PAGE && pushes.last().is_some_and(|p| time(&p["timestamp"]) >= since)), ..Default::default() };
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
            Ok(t) => {
                let full = t.full.then(|| "GitHub had more to tell than Council reads at once, so some pushes may be missing. Choose a shorter time.".to_string());
                (t, full)
            }
            Err(e) => (Told::default(), Some(format!("GitHub couldn't be asked, so pushes and merges may be missing. {}", explain(&e)))),
        },
        _ => (Told::default(), Some("GitHub isn't set up for this project, so pushes and merges can't be shown.".into())),
    };

    // What belongs to one card, or to one worker without a card.
    let threads: Vec<_> = st.store.threads(Some(project))?.into_iter().filter(|t| t.kind == "worker").collect();
    let by_id: HashMap<&str, &crate::store::Thread> = threads.iter().map(|t| (t.id.as_str(), t)).collect();
    let targets = st.store.review_targets()?;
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

    for t in &threads {
        let Some((at, said)) = worked(st, &t.id, since)? else { continue };
        let Some((key, blank)) = place(&t.id) else { continue };
        let item = items.entry(key).or_insert(blank);
        let reviews = targets.contains_key(&t.id);
        let w = item.worked.get_or_insert(Worked { at: 0, workers: vec![], said: String::new() });
        // A reviewer's words stand only where the worker itself said nothing.
        if !said.is_empty() && (w.said.is_empty() || (!reviews && at >= w.at)) {
            w.said = said;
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
    for (url, number, at) in &told.merged {
        let Some(t) = threads.iter().find(|t| t.pr_url.as_deref().is_some_and(|u| u.to_lowercase() == *url)) else { continue };
        let Some((key, blank)) = place(&t.id) else { continue };
        let pushed = items.entry(key).or_insert(blank).pushed.get_or_insert_with(Default::default);
        pushed.merged = Some(*number);
        pushed.at = pushed.at.max(*at);
    }
    // Completed, and still completed now.
    let done = |n: i64| card_by_number.get(&n).map(|i| &plan.cards[*i]).filter(|c| c.lane == Some(lanes::DONE));
    let moved = format!("→ {}", lanes::name(lanes::DONE));
    let ended = plan.log.iter().filter(|m| m.at >= since && m.text.ends_with(&moved)).filter_map(|m| Some((m.number?, m.at, m.why.clone())))
        .chain(told.closed.iter().map(|(n, at)| (*n, *at, "Its issue was closed on GitHub".to_string())));
    for (n, at, why) in ended {
        let Some(c) = done(n) else { continue };
        let item = items.entry(c.id.clone()).or_insert_with(|| of_card(c));
        // Council's own reason comes first, and says more.
        if item.completed.is_none() {
            item.completed = Some(Completed { at, why });
        }
    }

    let mut items: Vec<Item> = items.into_values().collect();
    for i in &mut items {
        i.at = [i.worked.as_ref().map(|w| w.at), i.completed.as_ref().map(|c| c.at), i.pushed.as_ref().map(|p| p.at)].into_iter().flatten().max().unwrap_or(0);
        if let Some(w) = &mut i.worked {
            w.workers.sort();
        }
    }
    items.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.title.cmp(&b.title)));
    Ok(Recent { since, until, items, problem })
}

fn of_card(c: &PlanCard) -> Item {
    Item { card: Some(c.id.clone()), number: c.number, title: c.title.clone(), ..Default::default() }
}

/// When this worker last did something in that time, and what it said last. A note of Council's own is no work.
fn worked(st: &AppState, thread: &str, since: i64) -> Result<Option<(i64, String)>> {
    let c = st.store.conn();
    let at: Option<i64> = c.query_row("SELECT max(created_at) FROM thread_items WHERE thread_id=?1 AND created_at>=?2 AND kind IN ('assistant','tool')", params![thread, since], |r| r.get(0))?;
    let Some(at) = at else { return Ok(None) };
    let said: Option<String> = c.query_row("SELECT text FROM thread_items WHERE thread_id=?1 AND created_at>=?2 AND kind='assistant' AND trim(text)<>'' ORDER BY created_at DESC, rowid DESC LIMIT 1", params![thread, since], |r| r.get(0)).optional()?;
    Ok(Some((at, first_words(&said.unwrap_or_default()))))
}
