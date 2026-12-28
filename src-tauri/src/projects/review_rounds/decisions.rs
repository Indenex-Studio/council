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

/// Whose word can change what a review needs.
pub const USER: &str = "the user";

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
    let mut found: Vec<Note> = vec![];
    let answered = super::store::answered(store)?;
    for d in store.decisions(&t.project_id)? {
        let Some(answer) = d.answer.as_deref().filter(|a| !a.trim().is_empty()) else { continue };
        // Council's own "may I run this" cards: a permission for one action, not a requirement.
        let permission = d.options == ["Allow", "Deny"];
        let ours = d.thread_id == t.id || d.signoff_for.as_deref() == Some(t.id.as_str()) || names(&d.question, &t.id, t.number);
        // An expired visual request was answered by Council, not by the user.
        let expired = d.signoff_for.is_some() && answer.starts_with(crate::store::EXPIRED_SIGNOFF);
        if permission || expired || !ours {
            continue;
        }
        found.push(Note {
            id: String::new(), at: answered.get(&d.id).copied().unwrap_or(d.ts), source: d.id, from: USER.into(), question: d.question.trim().into(),
            options: d.options.clone(), said: answer.trim().into(), superseded_by: None,
        });
    }
    let items = store.items(&t.id, None)?;
    for i in items.iter().filter(|i| told(i, t)) {
        let own = i.label == user;
        // What the coordinator adds during a review is steering, not a new requirement.
        if !own && known.is_some_and(|k| !k.iter().any(|n| n.source == i.id)) {
            continue;
        }
        let from = if own { USER } else { "the coordinator" };
        found.push(Note { id: String::new(), source: i.id.clone(), at: i.created_at, from: from.into(), question: String::new(), options: vec![], said: i.text.trim().into(), superseded_by: None });
    }
    found.sort_by_key(|n| n.at);
    number(&mut found, known.unwrap_or_default());
    // On the full texts: two questions can look the same once their private parts are gone.
    supersede(&mut found);
    if cloud {
        for n in &mut found {
            n.question = cloud_safe(&n.question);
            n.said = cloud_safe(&n.said);
            n.options.iter_mut().for_each(|o| *o = cloud_safe(o));
        }
    }
    Ok(found)
}

/// A message from a person or the coordinator that reached the worker after its assignment. One that
/// failed, still waits, or may not have arrived asks nothing of the work.
fn told(i: &Item, t: &Thread) -> bool {
    let arrived = matches!(i.status.as_deref(), None | Some("sent" | "cloud_sent" | "cloud_acknowledged"));
    i.kind == "user" && i.label != "Council" && !i.text.trim().is_empty() && arrived && i.text.trim() != t.task.trim()
}

/// Whether a text names this worker: by its id, as `T12`, or as "thread 12" or "worker 12". The number
/// has to be the whole word: "thread 2a5b81ec-..." is an id and says nothing about thread 2.
pub fn names(text: &str, id: &str, number: i64) -> bool {
    let low = text.to_lowercase();
    let number = number.to_string();
    if text.split(|c: char| !c.is_alphanumeric()).any(|w| w.strip_prefix('T') == Some(number.as_str())) {
        return true;
    }
    low.contains(id) || ["thread", "worker"].iter().any(|w| {
        low.match_indices(w).any(|(at, _)| {
            let rest = low[at + w.len()..].trim_start_matches([' ', '#']);
            let word = rest.split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_')).next().unwrap_or_default();
            // "thread 2.5" is no whole number either.
            let more = rest[word.len()..].strip_prefix('.').is_some_and(|r| r.starts_with(|c: char| c.is_alphanumeric()));
            word.trim_end_matches(['-', '_']) == number && !more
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

/// The same question answered again: only the newest answer stands. It is the same with other spaces,
/// capitals or punctuation around its words, but a path or a name with signs in it counts as written.
fn supersede(notes: &mut [Note]) {
    let word = |w: &str| {
        let w = w.trim_end_matches(['.', ',', ';', ':', '?', '!', '"', '\'', ')', '`']).trim_start_matches(['"', '\'', '(', '`']);
        if w.chars().all(char::is_alphanumeric) { w.to_lowercase() } else { w.to_string() }
    };
    let key = |n: &Note| n.question.split_whitespace().map(word).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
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
    let mut next = Next::Anything;
    // Inside a private key, and after the start of its last line.
    let (mut key_block, mut key_end) = (false, false);
    let mut before = String::new();
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        let gap = &piece[word.len()..];
        if word.is_empty() {
            out.push_str(piece);
            continue;
        }
        // -----BEGIN ... KEY----- to -----END ... KEY-----
        if key_block {
            let ends = word.rfind("END");
            if (key_end && word.contains("-----")) || ends.is_some_and(|at| word[at..].contains("-----")) {
                (key_block, key_end) = (false, false);
                out.push_str(WITHHELD);
                out.push_str(gap);
            }
            key_end = key_block && (key_end || word.contains("-----END"));
            continue;
        }
        if word.contains("-----BEGIN") {
            key_block = true;
            continue;
        }
        let (hide, after) = judge(word, &before, next);
        before = word.to_lowercase();
        out.push_str(if hide { WITHHELD } else { word });
        out.push_str(gap);
        next = if after == Next::Line && gap.contains('\n') { Next::Anything } else { after };
    }
    if key_block {
        out.push_str(WITHHELD);
    }
    out
}

/// What the words so far say about the next one.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    Anything,
    /// After a secret's name without a sign: `password`. Only a sign or a value-like word counts.
    Named,
    /// After `password:`, `token =` or `Bearer`: the value.
    Value,
    /// Inside a value in this quotation mark.
    Quoted(char),
    /// The rest of the line, for cookies.
    Line,
}

const SCHEMES: [&str; 5] = ["bearer", "basic", "digest", "negotiate", "apikey"];

/// Whether to withhold this word, and what it says about the next one.
fn judge(word: &str, before: &str, next: Next) -> (bool, Next) {
    let low = word.to_lowercase();
    let bare = low.trim_matches(|c: char| !c.is_alphanumeric());
    let scheme = SCHEMES.contains(&bare);
    // "api key" and "private key" are names of two words.
    let secret = |name: &str| secret_name(name) || name == "key" && secret_name(&format!("{} key", before.trim_matches(|c: char| !c.is_alphanumeric())));
    // The value starts here, and goes on to the closing mark if it is quoted.
    let value = |v: &str| {
        let open = v.trim_start_matches(['(', '[', '{', ',']);
        let mark = open.chars().next().filter(|c| matches!(c, '"' | '\'' | '`' | '“'));
        let close = mark.map(|m| if m == '“' { '”' } else { m });
        let scheme = SCHEMES.contains(&v.to_lowercase().trim_matches(|c: char| !c.is_alphanumeric()));
        match close {
            Some(c) if !open.chars().skip(1).any(|x| x == c) => Next::Quoted(c),
            _ if scheme => Next::Value,
            _ => Next::Anything,
        }
    };
    match next {
        Next::Line => return (true, next),
        Next::Quoted(c) => return (true, if word.contains(c) { Next::Anything } else { next }),
        Next::Value if matches!(word, "=" | ":" | "=>" | ":=" | "==" | "is") => return (false, Next::Value),
        Next::Value => return (true, value(word)),
        Next::Named if matches!(word, "=" | ":" | "=>" | ":=" | "==") => return (false, Next::Value),
        Next::Named if matches!(low.as_str(), "is" | "was" | "ist" | "to") => return (false, Next::Named),
        Next::Named if word.chars().any(|c| c.is_ascii_digit()) || bare.contains(['-', '_', '!', '$', '%', '#']) && !secret_name(bare) => return (true, Next::Anything),
        _ => {}
    }
    // The name and its value in one word: `TOKEN=abc`, `"password":"x`, `--token=abc`.
    if let Some((at, sign)) = low.char_indices().find(|(_, c)| matches!(c, '=' | ':')) {
        let name = low[..at].trim_matches(|c: char| !c.is_alphanumeric());
        if secret(name) {
            if name.ends_with("cookie") {
                return (at + sign.len_utf8() < word.len(), Next::Line);
            }
            let rest = word.get(at + sign.len_utf8()..).unwrap_or_default().trim_start_matches(['=', '>', ':']);
            return if rest.trim_matches(['*', '_']).is_empty() { (false, Next::Value) } else { (true, value(rest)) };
        }
    }
    if private(word) {
        return (true, Next::Anything);
    }
    if scheme && bare != "basic" && bare != "digest" {
        return (false, Next::Named);
    }
    let ends = word.ends_with(['.', ',', ';', '?', '!']);
    // `--password abc` is a value whatever it looks like.
    (false, if !secret(bare) || ends { Next::Anything } else if word.starts_with("--") { Next::Value } else { Next::Named })
}

fn secret_name(name: &str) -> bool {
    let name = name.replace(['-', ' '], "_");
    ["password", "passwort", "passwd", "passphrase", "pwd", "token", "secret", "api_key", "apikey", "private_key", "access_key", "secret_key", "privatekey", "accesskey", "secretkey",
        "credential", "credentials", "authorization", "cookie"].iter().any(|s| name.ends_with(s))
}

fn private(word: &str) -> bool {
    let low = word.to_lowercase();
    let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
    // Only from the root: `src/home/page.ts` is in the repository.
    let folder = ["/home/", "/users/", "/root/", "/run/media/", "/run/user/", "/mnt/", "/media/", "/volumes/", "\\users\\"].iter().any(|p| {
        low.match_indices(p).any(|(at, _)| low[..at].chars().last().is_none_or(|c| !c.is_alphanumeric() && !matches!(c, '.' | '-' | '_') || p.starts_with('\\') || low[..at].ends_with("file://")))
    }) || word.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '~').starts_with("~/") || low.contains("=~/");
    let mail = word.match_indices('@').any(|(at, _)| {
        let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
        let user: String = word[..at].chars().rev().take_while(|c| part(*c)).collect();
        let host: String = word[at + 1..].chars().take_while(|c| part(*c)).collect();
        let end = host.trim_end_matches('.').rsplit('.').next().unwrap_or_default().to_lowercase();
        !user.is_empty() && user != "tig" && host.contains('.') && end.len() >= 2 && end.bytes().all(|b| b.is_ascii_alphabetic())
            && !matches!(end.as_str(), "png" | "jpg" | "jpeg" | "svg" | "webp" | "gif" | "avif" | "ico") && host.trim_end_matches('.') != "users.noreply.github.com"
    });
    // `https://name:secret@host`
    let login = low.split_once("://").and_then(|(_, r)| r.split('/').next()).and_then(|h| h.rsplit_once('@')).is_some_and(|(user, _)| user.contains(':'));
    let token = ["ghp_", "gho_", "ghs_", "ghu_", "ghr_", "github_pat_", "sk-", "xoxb-", "xoxp-", "xoxa-", "akia", "asia", "glpat-", "npm_", "aiza", "eyj"].iter()
        .any(|p| low.match_indices(p).any(|(at, _)| low[at..].len() >= 16 && low[..at].chars().last().is_none_or(|c| !c.is_alphanumeric())));
    // An address in a private network.
    let address = word.split(|c: char| !c.is_ascii_digit() && c != '.').any(|a| {
        let n: Vec<u8> = a.trim_matches('.').split('.').filter_map(|p| p.parse().ok()).collect();
        a.trim_matches('.').split('.').count() == 4 && matches!(n.as_slice(), [10, _, _, _] | [192, 168, _, _] | [172, 16..=31, _, _] | [100, 64..=127, _, _])
    });
    // Long random text. Commits and hashes are hexadecimal, and paths have separators.
    let random = bare.len() >= 32 && bare.bytes().all(|b| b.is_ascii_alphanumeric() || b"+=".contains(&b)) && !bare.bytes().all(|b| b.is_ascii_hexdigit())
        && bare.bytes().any(|b| b.is_ascii_digit()) && bare.bytes().any(|b| b.is_ascii_uppercase()) && bare.bytes().any(|b| b.is_ascii_lowercase());
    folder || mail || login || token || address || random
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
