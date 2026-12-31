//! Knowledge: what Council records by itself, and the repo's docs as bite-sized sections.
//!
//! The repo is the source of truth for decisions and design; Council indexes its Markdown (the root's
//! .md files, docs/, wiki/ and any folders the project adds) and keeps a backup record of what happens
//! in Council: decisions the user answers, reviews, visual sign-offs and finished work. None of this
//! needs a model.

use crate::state::AppState;
use crate::store::{Decision, NewEntry, Project, Thread};
use anyhow::Result;
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 20_000;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const SECTION_CHARS: usize = 6_000;
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", ".godot", ".import", "addons", "bin", "obj", "dist", "build", ".venv", "vendor"];

fn emit(st: &AppState, project_id: &str) {
    crate::chats::emit_raw(st, "knowledge-changed", serde_json::json!({"project_id": project_id}));
}

/// Split Markdown into sections at headings (levels 1–3, outside code fences). Each section is titled
/// with its heading path, e.g. "DECISIONS › Networking › Server tick". Long sections are cut in parts.
pub fn chunk_markdown(file_title: &str, text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    let mut path: Vec<String> = vec![];
    let mut body = String::new();
    let mut in_fence = false;
    let flush = |out: &mut Vec<(String, String)>, path: &[String], body: &mut String| {
        let b = body.trim();
        if !b.is_empty() {
            let mut segs: Vec<String> = vec![file_title.to_string()];
            for h in path.iter() {
                // "DECISIONS › DECISIONS": a file whose first heading repeats its name.
                if !segs.last().map(|l| l.eq_ignore_ascii_case(h) || l.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(h))).unwrap_or(false) {
                    segs.push(h.clone());
                }
            }
            let title = segs.join(" › ");
            let chars: Vec<char> = b.chars().collect();
            let parts = chars.chunks(SECTION_CHARS).count();
            for (i, part) in chars.chunks(SECTION_CHARS).enumerate() {
                let t = if parts > 1 { format!("{title} ({}/{parts})", i + 1) } else { title.clone() };
                out.push((t, part.iter().collect()));
            }
        }
        body.clear();
    };
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        let level = if in_fence { 0 } else { trimmed.chars().take_while(|c| *c == '#').count() };
        if (1..=3).contains(&level) && trimmed[level..].starts_with(' ') {
            flush(&mut out, &path, &mut body);
            let heading = trimmed[level..].trim().trim_end_matches('#').trim().to_string();
            path.truncate(level - 1);
            while path.len() < level - 1 {
                path.push(String::new());
            }
            path.push(heading);
            path.retain(|p| !p.is_empty());
            continue;
        }
        body.push_str(line);
        body.push('\n');
    }
    flush(&mut out, &path, &mut body);
    out
}

/// The Markdown files Council indexes for a project, as paths relative to the repo.
pub fn doc_files(repo: &Path, extra: &[String]) -> Vec<String> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(repo) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("md")) {
                out.push(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    let mut dirs: Vec<String> = vec!["docs".into(), "wiki".into()];
    dirs.extend(extra.iter().map(|d| d.trim().trim_matches('/').to_string()).filter(|d| !d.is_empty() && !d.contains("..")));
    dirs.dedup();
    for d in dirs {
        walk(repo, &repo.join(&d), &mut out);
    }
    out.sort();
    out.dedup();
    out.truncate(MAX_FILES);
    out
}

fn walk(repo: &Path, dir: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_FILES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let p = e.path();
        if ft.is_dir() {
            if !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_str()) {
                walk(repo, &p, out);
            }
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("md")) {
            if let Ok(rel) = p.strip_prefix(repo) {
                out.push(rel.to_string_lossy().into_owned());
            }
        }
    }
}

/// Bumped when the way files are split changes, so every file is read again once (it's added to
/// the stored modification time).
const INDEX_VERSION: i64 = 1;

fn mtime(p: &Path) -> Option<i64> {
    let m = std::fs::metadata(p).ok()?;
    if m.len() > MAX_FILE_BYTES {
        return None;
    }
    m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

fn file_title(rel: &str) -> String {
    let p = Path::new(rel);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    match p.parent().map(|d| d.to_string_lossy().into_owned()).filter(|d| !d.is_empty()) {
        Some(d) => format!("{d}/{stem}"),
        None => stem,
    }
}

/// Bring the project's repo docs up to date: re-read changed files, drop deleted ones. Returns
/// (files re-indexed, files dropped).
pub fn index_repo(st: &AppState, project: &Project) -> Result<(usize, usize)> {
    let Some(repo) = project.repo_path.as_deref().map(PathBuf::from).filter(|r| r.is_dir()) else { return Ok((0, 0)) };
    let known = st.store.indexed_files(&project.id)?;
    let files = doc_files(&repo, &project.worker_tools.knowledge_paths);
    let mut changed = 0;
    for rel in &files {
        let Some(m) = mtime(&repo.join(rel)) else { continue };
        let m = m + INDEX_VERSION;
        if known.get(rel) == Some(&m) {
            continue;
        }
        let text = std::fs::read_to_string(repo.join(rel)).unwrap_or_default();
        st.store.replace_file_entries(&project.id, rel, m, &chunk_markdown(&file_title(rel), &text))?;
        changed += 1;
    }
    let mut dropped = 0;
    for rel in known.keys().filter(|k| !files.contains(k)) {
        st.store.forget_file(&project.id, rel)?;
        dropped += 1;
    }
    if changed + dropped > 0 {
        emit(st, &project.id);
    }
    Ok((changed, dropped))
}

/// Re-index in the background (the view calls this when it opens).
pub fn refresh_in_background(st: std::sync::Arc<AppState>, project_id: String) {
    // Tauri runs sync commands on the main thread, outside Tokio: use its runtime handle.
    tauri::async_runtime::spawn_blocking(move || {
        if let Ok(p) = st.store.project(&project_id) {
            if let Err(e) = index_repo(&st, &p) {
                eprintln!("council: indexing docs for {}: {e:#}", p.name);
            }
        }
    });
}

// ---- quick answers -------------------------------------------------------------------------------

#[derive(serde::Serialize)]
pub struct Source {
    pub n: usize,
    pub id: String,
    pub kind: String,
    pub title: String,
}

#[derive(serde::Serialize)]
pub struct Answer {
    pub answer: String,
    pub sources: Vec<Source>,
    pub account: String,
}

/// Answer a question from the project's Knowledge with one model reply (no tools), citing entries.
pub async fn ask(st: &std::sync::Arc<AppState>, project_id: &str, question: &str) -> Result<Answer> {
    let question = question.trim();
    anyhow::ensure!(!question.is_empty() && question.len() <= 4000, "Ask a question (up to 4,000 characters)");
    let project = st.store.project(project_id)?;
    let _ = index_repo(st, &project);
    let entries = st.store.relevant_entries(project_id, question, 12)?;
    let account_id = project.coordinator_account_id.clone().or_else(|| st.store.accounts().ok().and_then(|a| a.first().map(|a| a.id.clone()))).ok_or_else(|| anyhow::anyhow!("Add an account first"))?;
    let account = st.store.account(&account_id)?;
    let mut ctx = String::new();
    let mut sources = vec![];
    for (i, e) in entries.iter().enumerate() {
        let body: String = e.body.chars().take(2500).collect();
        ctx.push_str(&format!("[{}] ({}) {}\n{}\n\n", i + 1, e.kind, e.title, body));
        sources.push(Source { n: i + 1, id: e.id.clone(), kind: e.kind.clone(), title: e.title.clone() });
    }
    let prompt = format!(
        "You answer questions about the project \"{}\" from its knowledge base. Use only the numbered notes below. Answer in a few short lines or bullets, most useful first, and cite notes like [2]. If the notes don't answer it, say so in one line and say what to search for or who might know.\n\nNotes:\n{}\nQuestion: {question}",
        project.name,
        if ctx.is_empty() { "(none matched)\n".to_string() } else { ctx }
    );
    let (answer, used) = quick_any(st, Some(&account.id), &prompt, std::time::Duration::from_secs(300)).await?;
    Ok(Answer { answer, sources, account: used })
}

// ---- automatic titles ---------------------------------------------------------------------------------

/// One short model call on the project's coordinator account (or the first account), ephemeral.
pub async fn quick(st: &std::sync::Arc<AppState>, project_id: Option<&str>, prompt: &str) -> Result<String> {
    let preferred = project_id.and_then(|p| st.store.project(p).ok()).and_then(|p| p.coordinator_account_id);
    Ok(quick_any(st, preferred.as_deref(), prompt, std::time::Duration::from_secs(120)).await?.0)
}

/// A background model call (index, parking lot, titles, Ask Knowledge): the preferred account first,
/// then any other account, skipping accounts known to be at their usage limit. An account that hits
/// its limit here is marked limited (as in Ask) and the next one is tried. Returns (text, account name).
pub async fn quick_any(st: &std::sync::Arc<AppState>, preferred: Option<&str>, prompt: &str, timeout: std::time::Duration) -> Result<(String, String)> {
    quick_on(st, preferred, prompt, timeout, false).await
}

/// `quick_any` with the account's small model, for text that needs no hard thinking.
pub async fn quick_light(st: &std::sync::Arc<AppState>, preferred: Option<&str>, prompt: &str, timeout: std::time::Duration) -> Result<(String, String)> {
    quick_on(st, preferred, prompt, timeout, true).await
}

async fn quick_on(st: &std::sync::Arc<AppState>, preferred: Option<&str>, prompt: &str, timeout: std::time::Duration, light: bool) -> Result<(String, String)> {
    use crate::backends::{turn::TurnStatus, BackendKind};
    let accounts = st.store.accounts()?;
    anyhow::ensure!(!accounts.is_empty(), "Add an account first");
    let now = crate::store::now_ms();
    let limited = |id: &str| st.limits.lock().unwrap_or_else(|p| p.into_inner()).get(id).map(|l| l.limited && l.resets_at.map(|r| r > now).unwrap_or(true)).unwrap_or(false);
    let mut order: Vec<_> = accounts.iter().filter(|a| Some(a.id.as_str()) == preferred).collect();
    order.extend(accounts.iter().filter(|a| Some(a.id.as_str()) != preferred));
    let mut last = anyhow::anyhow!("Every account is at its usage limit right now");
    // One that is being signed in to comes last, and is then waited for.
    order.sort_by_key(|a| st.gate.is_closed(&a.id));
    for account in order.into_iter().filter(|a| !limited(&a.id)) {
        let _use = st.gate.enter(&account.id).await;
        let dir = st.paths.new_scratch("quick")?;
        let mut spec = match crate::chats::seat_spec(st, account, dir).await {
            Ok(s) => s,
            Err(e) => {
                last = e;
                continue;
            }
        };
        spec.ephemeral = true;
        if light {
            match account.kind {
                BackendKind::Claude => (spec.model, spec.effort) = (Some("haiku".into()), None),
                // Which small models a ChatGPT account has differs, so it keeps its own and thinks less.
                BackendKind::Codex => spec.effort = Some("low".into()),
            }
        }
        let out = match crate::backends::turn::run(&spec, prompt, tokio_util::sync::CancellationToken::new(), timeout, |_, _| {}).await {
            Ok(o) => o,
            Err(e) => {
                last = e;
                continue;
            }
        };
        match out.status {
            TurnStatus::Done => return Ok((out.text, account.name.clone())),
            TurnStatus::UsageLimit => {
                crate::chats::set_limit(st, &st.sink(), &account.id, true, out.resets_at);
                last = anyhow::anyhow!("{}", out.message.unwrap_or_else(|| "usage limit".into()));
            }
            TurnStatus::NotSignedIn => last = anyhow::anyhow!("{} isn't signed in", account.name),
            _ => return Err(anyhow::anyhow!("{}", out.message.unwrap_or_else(|| "The model didn't answer".into()))),
        }
    }
    Err(last)
}

#[derive(serde::Deserialize, Default)]
struct Titled {
    #[serde(default)]
    title: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    detail: String,
}

fn parse_titled(s: &str) -> Option<Titled> {
    let a = s.find('{')?;
    let b = s.rfind('}')?;
    let t: Titled = serde_json::from_str(s.get(a..=b)?).ok()?;
    (!t.title.trim().is_empty()).then_some(t)
}

const TITLE_RULES: &str = "The title must say specifically what it is about (name the system, feature, decision or problem), at most 80 characters, no quotes, no trailing period. Not generic like 'Discussion', 'Notes' or 'Question about the game'.";

/// Give a Knowledge entry a proper title (and tags if it has none), in the background. Only applied
/// if the title is still the provisional one (the user may have renamed it meanwhile).
pub fn auto_title_entry(st: std::sync::Arc<AppState>, id: String) {
    tauri::async_runtime::spawn(async move {
        let Ok(e) = st.store.entry(&id) else { return };
        let provisional = e.title.clone();
        let body: String = e.body.chars().take(6000).collect();
        let prompt = format!("Write a title and tags for this saved {} in a game developer's knowledge base. {TITLE_RULES} Tags: 1 to 4 lowercase topic words.\n\nReturn only JSON: {{\"title\": \"...\", \"tags\": [\"...\"]}}\n\nText:\n{body}", e.kind);
        match quick(&st, Some(&e.project_id), &prompt).await.map(|t| parse_titled(&t)) {
            Ok(Some(t)) => {
                let Ok(cur) = st.store.entry(&id) else { return };
                if cur.title != provisional {
                    return;
                }
                let tags = if cur.tags.is_empty() { t.tags } else { cur.tags.clone() };
                if st.store.update_entry(&id, t.title.trim(), &cur.body, &tags, cur.pinned).is_ok() {
                    emit(&st, &cur.project_id);
                }
            }
            Ok(None) => eprintln!("council: no usable title for entry {id}"),
            Err(e) => eprintln!("council: titling entry {id}: {e:#}"),
        }
    });
}

/// Same for a parking-lot card made from a message: a title and a one-sentence detail.
pub fn auto_title_parked(st: std::sync::Arc<AppState>, id: String) {
    tauri::async_runtime::spawn(async move {
        let Ok(p) = st.store.parked_one(&id) else { return };
        let provisional = p.title.clone();
        let text: String = p.detail.chars().take(6000).collect();
        let prompt = format!("This message was put on a solo game developer's parking lot (side ideas to come back to). Name the idea in it. {TITLE_RULES} Detail: one or two sentences of context, what and why.\n\nReturn only JSON: {{\"title\": \"...\", \"detail\": \"...\"}}\n\nMessage:\n{text}");
        match quick(&st, Some(&p.project_id), &prompt).await.map(|t| parse_titled(&t)) {
            Ok(Some(t)) => {
                let Ok(cur) = st.store.parked_one(&id) else { return };
                if cur.title != provisional {
                    return;
                }
                let detail = if t.detail.trim().is_empty() { cur.detail.clone() } else { t.detail };
                if st.store.update_parked(&id, t.title.trim(), &detail, &cur.status).is_ok() {
                    crate::parking::changed(&st, &cur.project_id);
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("council: titling card {id}: {e:#}"),
        }
    });
}

// ---- automatic records (the backup of what happens in Council) ---------------------------------

fn record(st: &AppState, e: NewEntry) {
    let project = e.project_id.to_string();
    match st.store.upsert_entry(e) {
        Ok(_) => emit(st, &project),
        Err(err) => eprintln!("council: couldn't record knowledge: {err:#}"),
    }
}

fn first_line(s: &str, n: usize) -> String {
    let l = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").trim_start_matches(['#', ' ']);
    if l.chars().count() > n { format!("{}…", l.chars().take(n).collect::<String>()) } else { l.to_string() }
}

/// A question the user answered (ask_user, approvals of settings and project changes, sign-offs).
pub fn decision_answered(st: &AppState, d: &Decision) {
    let Some(answer) = d.answer.as_deref() else { return };
    let kind = if d.signoff_for.is_some() { "signoff" } else { "decision" };
    let body = format!("**Question** (asked by {}):\n{}\n\n**Answer:** {answer}", d.asked_by, d.question.trim());
    record(
        st,
        NewEntry {
            project_id: &d.project_id,
            kind,
            title: &first_line(&d.question, 120),
            body: &body,
            tags: vec![],
            source_kind: Some("thread"),
            source_id: Some(&d.thread_id),
            by_label: &st.settings().user_name,
            dedupe: Some(format!("decision:{}", d.id)),
            ..Default::default()
        },
    );
}

/// A worker finished a turn: what it said it did, its branch and PR. One entry per worker, updated.
pub fn work_finished(st: &AppState, t: &Thread, summary: &str) {
    if t.kind != "worker" || summary.trim().is_empty() {
        return;
    }
    let mut body = summary.trim().chars().take(8000).collect::<String>();
    if let Some(b) = &t.branch {
        body.push_str(&format!("\n\n**Branch:** `{b}`"));
    }
    if let Some(d) = crate::projects::delivery_of(t).and_then(|d| d.summary()) {
        body.push_str(&format!("\n**Not on GitHub yet:** {d}"));
    }
    let tags = vec![t.backend.clone(), if t.visual { "graphical".into() } else { String::new() }, t.issue.map(|n| format!("#{n}")).unwrap_or_default()];
    record(
        st,
        NewEntry {
            project_id: &t.project_id,
            kind: if t.profile == "read_only" { "review" } else { "work" },
            title: &format!("{} (thread {})", t.title, t.number),
            body: &body,
            tags,
            source_kind: Some("thread"),
            source_id: Some(&t.id),
            source_url: t.pr_url.as_deref(),
            by_label: &format!("Thread {}", t.number),
            dedupe: Some(format!("work:{}", t.id)),
        },
    );
}

/// A review recorded with record_review.
pub fn review_recorded(st: &AppState, reviewed: &Thread, by: &str, passed: bool, summary: &str, commit: &str) {
    record(
        st,
        NewEntry {
            project_id: &reviewed.project_id,
            kind: "review",
            title: &format!("Review of {} (thread {}): {}", reviewed.title, reviewed.number, if passed { "passed" } else { "failed" }),
            body: &format!("{}\n\n**Commit:** `{}` · **By:** {by}", summary.trim(), &commit[..commit.len().min(12)]),
            tags: vec![if passed { "passed".into() } else { "failed".into() }],
            source_kind: Some("thread"),
            source_id: Some(&reviewed.id),
            source_url: reviewed.pr_url.as_deref(),
            by_label: by,
            dedupe: Some(format!("review:{}:{commit}", reviewed.id)),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_sections() {
        let md = "Intro line.\n\n# Networking\nWe use ENet.\n## Tick rate\n30 Hz.\n```\n# not a heading\n```\n### Deep\nx\n# Art\nStylized.\n#nospace stays text\n";
        let s = chunk_markdown("DECISIONS", md);
        let titles: Vec<&str> = s.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(titles, ["DECISIONS", "DECISIONS › Networking", "DECISIONS › Networking › Tick rate", "DECISIONS › Networking › Tick rate › Deep", "DECISIONS › Art"]);
        assert!(s[2].1.contains("# not a heading"), "code fences aren't split");
        assert!(s[4].1.contains("#nospace"));
        let long = format!("# Big\n{}", "word ".repeat(3000));
        let parts = chunk_markdown("F", &long);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].0, "F › Big (1/3)");
    }

    #[test]
    fn indexes_and_updates_repo_docs() {
        let t = tempfile::tempdir().unwrap();
        let st = crate::state::AppState::new(crate::paths::Paths::under(t.path()), crate::store::Store::in_memory().unwrap(), Default::default());
        let repo = t.path().join("repo");
        std::fs::create_dir_all(repo.join("docs/net")).unwrap();
        std::fs::create_dir_all(repo.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(repo.join("tickets")).unwrap();
        std::fs::write(repo.join("DECISIONS.md"), "# Server\nAuthoritative.\n").unwrap();
        std::fs::write(repo.join("docs/net/sync.md"), "# Sync\nSnapshots.\n## Interp\n100 ms.\n").unwrap();
        std::fs::write(repo.join("node_modules/x/README.md"), "# no\n").unwrap();
        std::fs::write(repo.join("tickets/T1.md"), "# Ticket\nx\n").unwrap();
        let mut p = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), repo_path: Some(repo.to_string_lossy().into()), ..Default::default() }).unwrap();
        assert_eq!(index_repo(&st, &p).unwrap(), (2, 0));
        assert_eq!(st.store.entries(&p.id, Some("doc"), 100).unwrap().len(), 3);
        assert_eq!(index_repo(&st, &p).unwrap(), (0, 0), "unchanged files aren't re-read");
        // The project adds tickets/; a file is removed.
        p.worker_tools.knowledge_paths = vec!["tickets".into()];
        std::fs::remove_file(repo.join("DECISIONS.md")).unwrap();
        assert_eq!(index_repo(&st, &p).unwrap(), (1, 1));
        let titles: Vec<String> = st.store.entries(&p.id, Some("doc"), 100).unwrap().into_iter().map(|e| e.title).collect();
        assert!(titles.contains(&"docs/net/sync › Interp".to_string()), "{titles:?}");
        assert!(titles.contains(&"tickets/T1 › Ticket".to_string()));
        assert!(!titles.iter().any(|t| t.starts_with("DECISIONS")));
        assert_eq!(st.store.search(&p.id, "snapshots", 10).unwrap().len(), 1);
    }
}
