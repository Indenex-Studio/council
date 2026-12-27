//! What the user decided about this job after it was assigned, for its reviewer: dated, with the
//! choices that were offered, and only what belongs to this job.

use crate::store::{Item, Store, Thread};
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// `DEC-n` for an answered question, `MSG-n` for a message to the worker.
    pub id: String,
    /// The stored row it comes from, so that later reads keep its number.
    pub source: String,
    pub at: i64,
    pub from: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    pub said: String,
    #[serde(default)]
    pub superseded_by: Option<String>,
}

impl Note {
    pub fn text(&self) -> String {
        let when = date(self.at);
        if self.question.is_empty() {
            return format!("{when}, {} told the worker: {}", self.from, self.said);
        }
        let offered = if self.options.is_empty() { String::new() } else { format!(" (offered: {})", self.options.join(" | ")) };
        format!("{when}, {} decided: {} To the question: {}{offered}", self.from, self.said, self.question)
    }
}

/// Decisions of this job, oldest first. `known` holds the ones this round started
/// with: they keep their numbers, and only the user's own messages are added to them.
pub fn collect(store: &Store, t: &Thread, user: &str, cloud: bool, known: Option<&[Note]>) -> Result<Vec<Note>> {
    let safe = |s: &str| if cloud { cloud_safe(s) } else { s.to_string() };
    let mut found: Vec<Note> = vec![];
    for d in store.decisions(&t.project_id)? {
        let Some(answer) = d.answer.as_deref().filter(|a| !a.trim().is_empty()) else { continue };
        // Council's own "may I run this" cards: a permission for one action, not a requirement.
        let permission = d.options == ["Allow", "Deny"];
        let ours = d.thread_id == t.id || d.signoff_for.as_deref() == Some(t.id.as_str()) || names(&d.question, t);
        if permission || !ours {
            continue;
        }
        found.push(Note {
            id: String::new(), source: d.id, at: d.ts, from: "the user".into(), question: safe(d.question.trim()),
            options: d.options.iter().map(|o| safe(o)).collect(), said: safe(answer.trim()), superseded_by: None,
        });
    }
    let items = store.items(&t.id, None)?;
    for i in items.iter().filter(|i| told(i, t)) {
        let own = i.label == user;
        // What the coordinator adds during a review is steering, not a new requirement.
        if !own && known.is_some_and(|k| !k.iter().any(|n| n.source == i.id)) {
            continue;
        }
        let from = if own { "the user" } else { "the coordinator" };
        found.push(Note { id: String::new(), source: i.id.clone(), at: i.created_at, from: from.into(), question: String::new(), options: vec![], said: safe(i.text.trim()), superseded_by: None });
    }
    found.sort_by_key(|n| n.at);
    number(&mut found, known.unwrap_or_default());
    supersede(&mut found);
    Ok(found)
}

/// A message to the worker from a person or the coordinator, after its assignment.
fn told(i: &Item, t: &Thread) -> bool {
    i.kind == "user" && i.label != "Council" && !i.text.trim().is_empty() && i.status.as_deref() != Some("cloud_rejected") && i.text.trim() != t.task.trim()
}

/// Whether a question names this worker, by its id or as "thread 12" or "worker 12".
fn names(question: &str, t: &Thread) -> bool {
    let low = question.to_lowercase();
    low.contains(&t.id) || ["thread", "worker"].iter().any(|w| {
        low.match_indices(w).any(|(at, _)| {
            let rest = low[at + w.len()..].trim_start_matches([' ', '#']);
            let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
            n.parse() == Ok(t.number)
        })
    })
}

fn number(notes: &mut [Note], known: &[Note]) {
    let next = |prefix: &str| known.iter().filter_map(|n| n.id.strip_prefix(prefix)?.parse::<usize>().ok()).max().unwrap_or(0) + 1;
    let (mut dec, mut msg) = (next("DEC-"), next("MSG-"));
    for n in notes {
        if let Some(k) = known.iter().find(|k| k.source == n.source) {
            n.id = k.id.clone();
            continue;
        }
        let (prefix, count) = if n.question.is_empty() { ("MSG-", &mut msg) } else { ("DEC-", &mut dec) };
        n.id = format!("{prefix}{count}");
        *count += 1;
    }
}

/// The same question answered again: only the newest answer stands.
fn supersede(notes: &mut [Note]) {
    let key = |n: &Note| n.question.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").to_lowercase();
    for at in 0..notes.len() {
        let k = key(&notes[at]);
        if k.is_empty() {
            continue;
        }
        let newer = notes[at + 1..].iter().rev().find(|n| key(n) == k).map(|n| n.id.clone());
        notes[at].superseded_by = newer;
    }
}

const WITHHELD: &str = "[withheld]";

/// An excerpt without what must not leave this computer: secrets, addresses, private folders.
pub fn cloud_safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut label = false;
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        if word.is_empty() {
            out.push_str(piece);
            continue;
        }
        if label || private(word) {
            out.push_str(WITHHELD);
            out.push_str(&piece[word.len()..]);
        } else {
            out.push_str(piece);
        }
        label = labels_secret(word);
    }
    out
}

fn labels_secret(word: &str) -> bool {
    let low = word.trim_matches(|c: char| !c.is_alphanumeric() && c != ':' && c != '=').to_lowercase();
    low.strip_suffix([':', '=']).is_some_and(secret_name)
}

fn secret_name(name: &str) -> bool {
    ["password", "passwort", "passwd", "token", "secret", "api_key", "apikey", "api-key", "private_key", "client_secret"].iter().any(|s| name.ends_with(s))
}

fn private(word: &str) -> bool {
    let low = word.to_lowercase();
    let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
    let folder = ["/home/", "/users/", "/root/", "/run/media/", "/run/user/", "/mnt/", "\\users\\"].iter().any(|p| low.contains(p)) || word.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '~').starts_with("~/");
    let mail = bare.split_once('@').is_some_and(|(a, b)| !a.is_empty() && a != "git" && b.contains('.') && b != "users.noreply.github.com");
    let token = ["ghp_", "gho_", "ghs_", "ghu_", "github_pat_", "sk-", "xoxb-", "xoxp-", "akia", "glpat-", "eyj"].iter().any(|p| bare.len() >= 16 && bare.to_lowercase().starts_with(p));
    let assigned = low.split_once(['=', ':']).is_some_and(|(name, value)| !value.is_empty() && secret_name(name.trim_matches(|c: char| !c.is_alphanumeric())));
    // Long random text. Commits and hashes are hexadecimal, and paths have separators.
    let random = bare.len() >= 32 && bare.bytes().all(|b| b.is_ascii_alphanumeric() || b"+=".contains(&b)) && !bare.bytes().all(|b| b.is_ascii_hexdigit())
        && bare.bytes().any(|b| b.is_ascii_digit()) && bare.bytes().any(|b| b.is_ascii_uppercase()) && bare.bytes().any(|b| b.is_ascii_lowercase());
    folder || mail || token || assigned || random
}

/// `2026-07-01 14:05 UTC`.
pub fn date(ms: i64) -> String {
    let minutes = ms.div_euclid(60_000);
    let (days, rest) = (minutes.div_euclid(1440), minutes.rem_euclid(1440));
    // Days since 1970 to a calendar date (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rest / 60, rest % 60)
}
