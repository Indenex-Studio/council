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
/// with: they keep their numbers, and only the user's own messages are added to them. The texts are whole.
pub fn collect(store: &Store, t: &Thread, user: &str, known: Option<&[Note]>) -> Result<Vec<Note>> {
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
    Ok(found)
}

/// The same notes as a cloud may see them. Everything is judged on the full ones first.
pub fn redact(notes: &mut [Note]) {
    for n in notes {
        n.question = cloud_safe(&n.question);
        n.said = cloud_safe(&n.said);
        n.options.iter_mut().for_each(|o| *o = cloud_safe(o));
    }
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
    scan(text).into_iter().map(|p| p.safe).collect()
}

/// One word with the space after it: as a cloud may see it, and what was withheld.
struct Piece {
    safe: String,
    hidden: Option<Detail>,
}

struct Detail {
    word: String,
    /// The value of a secret by its place in the text. Otherwise the word itself shows what it is.
    value: bool,
}

fn scan(text: &str) -> Vec<Piece> {
    let mut out: Vec<Piece> = vec![];
    let mut next = Next::Anything;
    // Inside a private key, and after the start of its last line.
    let (mut key_block, mut key_end) = (false, false);
    let mut before = String::new();
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        let gap = &piece[word.len()..];
        if word.is_empty() {
            out.push(Piece { safe: piece.into(), hidden: None });
            continue;
        }
        // -----BEGIN ... KEY----- to -----END ... KEY-----
        if key_block {
            let ends = word.rfind("END");
            let done = (key_end && word.contains("-----")) || ends.is_some_and(|at| word[at..].contains("-----"));
            if done {
                (key_block, key_end) = (false, false);
            }
            let detail = (word.len() > 7 && !word.contains("-----")).then(|| Detail { word: word.into(), value: true });
            out.push(Piece { safe: if done { format!("{WITHHELD}{gap}") } else { String::new() }, hidden: detail });
            key_end = key_block && (key_end || word.contains("-----END"));
            continue;
        }
        if word.contains("-----BEGIN") {
            key_block = true;
            continue;
        }
        let (hide, after) = judge(word, &before, next);
        let value = matches!(next, Next::Named | Next::Value | Next::Quoted(_) | Next::Line);
        before = word.to_lowercase();
        out.push(Piece { safe: format!("{}{gap}", if hide { WITHHELD } else { word }), hidden: hide.then(|| Detail { word: word.into(), value }) });
        next = if after == Next::Line && gap.contains('\n') { Next::Anything } else { after };
    }
    if key_block {
        out.push(Piece { safe: WITHHELD.into(), hidden: None });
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
        let open = v.trim_start_matches(['(', '[', '{', ',', '\\']);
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
        Next::Quoted(c) => return (true, match word.split_once(c) {
            // Another name can follow in the same word: `x","token":`.
            Some((_, rest)) => names_value(rest, &secret, &value).1,
            None => next,
        }),
        Next::Value if matches!(word, "=" | ":" | "=>" | ":=" | "==" | "is") => return (false, Next::Value),
        Next::Value => {
            let (_, after) = names_value(word, &secret, &value);
            return (true, if after == Next::Anything { value(word) } else { after });
        }
        Next::Named if matches!(word, "=" | ":" | "=>" | ":=" | "==") => return (false, Next::Value),
        Next::Named if matches!(low.as_str(), "is" | "was" | "ist" | "to") => return (false, Next::Named),
        Next::Named if word.chars().any(|c| c.is_ascii_digit()) || bare.contains(['-', '_', '!', '$', '%', '#']) && !secret_name(bare) => return (true, Next::Anything),
        _ => {}
    }
    // Names and their values in one word: `TOKEN=abc`, `{"user":"x","token":"y"}`, `?a=1&token=y`.
    let (hidden, after) = names_value(word, &secret, &value);
    let open = unescaped(word);
    let escaped = open != word && (names_value(&open, &secret, &value).0 || private(&open));
    if hidden || private(word) || escaped {
        return (true, after);
    }
    if after != Next::Anything {
        return (false, after);
    }
    if scheme && bare != "basic" && bare != "digest" {
        return (false, Next::Named);
    }
    let ends = word.ends_with(['.', ',', ';', '?', '!']);
    // `--password abc` is a value whatever it looks like.
    (false, if !secret(bare) || ends { Next::Anything } else if word.starts_with("--") { Next::Value } else { Next::Named })
}

/// Look at every name with a sign behind it in one word. Whether a secret's value is in it, and what
/// the last such name says about the next word.
fn names_value(word: &str, secret: &dyn Fn(&str) -> bool, value: &dyn Fn(&str) -> Next) -> (bool, Next) {
    let (mut hide, mut next) = (false, Next::Anything);
    for (at, sign) in word.char_indices().filter(|(_, c)| matches!(c, '=' | ':')) {
        let name = word[..at].to_lowercase();
        let name = name.trim_matches(|c: char| !c.is_alphanumeric());
        if !secret(name) {
            continue;
        }
        let rest = word[at + sign.len_utf8()..].trim_start_matches(['=', '>', ':']);
        if name.ends_with("cookie") {
            return (hide || !rest.is_empty(), Next::Line);
        }
        if rest.trim_matches(['*', '_', '\\', '"', '\'']).is_empty() && !rest.contains(['"', '\'']) {
            next = Next::Value;
        } else {
            (hide, next) = (true, value(rest));
        }
    }
    (hide, next)
}

/// A word without the escapes that hide its signs: `%2Fhome%2Fx`, `token%3Dx`, `\/home\/x`.
fn unescaped(word: &str) -> String {
    let mut out = word.replace("\\/", "/");
    for (from, to) in [("%2f", "/"), ("%3d", "="), ("%3a", ":"), ("%22", "\""), ("%26", "&"), ("%40", "@")] {
        out = out.replace(from, to).replace(&from.to_uppercase(), to);
    }
    out
}

/// What is in the repository, to tell its paths from the private folder in front of them.
#[derive(Default)]
pub struct Inside {
    /// Files known by name: what the job changed, and where findings are.
    pub files: std::collections::BTreeSet<String>,
    /// Checkouts of it on this computer.
    pub roots: Vec<std::path::PathBuf>,
    /// What the repository is called. Its folder's name is no secret.
    pub names: Vec<String>,
}

impl Inside {
    /// Whether this is a path in the repository, with or without a line number.
    fn has(&self, path: &str) -> bool {
        let path = path.split(['#', ':']).next().unwrap_or_default().trim_end_matches(|c: char| !c.is_alphanumeric());
        let parts = std::path::Path::new(path).components().all(|c| matches!(c, std::path::Component::Normal(_)));
        !path.is_empty() && parts && (self.files.iter().any(|f| f.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))) || self.roots.iter().any(|r| r.join(path).exists()))
    }

    /// Where the part inside the repository begins in this word.
    fn begins(&self, word: &str) -> Option<usize> {
        std::iter::once(0).chain(word.match_indices('/').map(|(i, _)| i + 1)).find(|i| self.has(&word[*i..]))
    }

    /// Withhold the private folder in front of a path of the repository, and keep that path.
    fn shorten(&self, text: &str) -> String {
        text.split_inclusive(char::is_whitespace).map(|piece| {
            let from = piece.find(['/', '~']).filter(|_| private(piece.trim_end()));
            let Some(from) = from else { return piece.to_string() };
            match self.begins(&piece[from..]) {
                Some(at) if at > 1 => format!("{}[withheld]/{}", &piece[..from], &piece[from + at..]),
                _ => piece.to_string(),
            }
        }).collect()
    }

    /// `cloud_safe` for somebody who works in this repository.
    pub fn safe(&self, text: &str) -> String {
        cloud_safe(&self.shorten(text))
    }
}

/// The private details of some texts, to find them again in another one that quotes only a part of them.
#[derive(Default)]
pub struct Hidden {
    inside: Inside,
    /// Whole details, as they were written.
    whole: std::collections::BTreeSet<String>,
    /// The words of folders, addresses and names: each is known by itself.
    words: std::collections::BTreeSet<String>,
    /// The words of secrets: any piece of one gives a part of it away.
    secrets: std::collections::BTreeSet<String>,
    /// Folder names that say nothing: the repository's own.
    open: std::collections::BTreeSet<String>,
}

/// Words every text has. A value that is one of them ("token: missing") is none.
const EVERYDAY: [&str; 62] = ["the", "and", "for", "not", "with", "from", "that", "this", "then", "when", "are", "was", "were", "has", "have", "its", "but", "all", "any", "can", "will", "must", "should", "into", "only", "here", "there", "which", "none", "null", "nil",
    "true", "false", "empty", "missing", "unset", "value", "withheld", "string", "text", "line", "file", "before", "after", "instead", "again", "still", "also", "invalid", "expired", "wrong", "optional", "required", "shown", "sent", "read", "written", "stored", "saved", "lost", "test", "example"];

/// Folders and parts of addresses that everybody has.
const COMMON: [&str; 48] = ["home", "users", "user", "work", "root", "media", "system", "host", "run", "var", "mnt", "com", "org", "net", "mail", "https", "http", "ftp", "ssh", "postgres", "mysql", "redis", "app", "apps", "src", "lib", "bin", "etc", "tmp", "usr", "data", "docs",
    "documents", "desktop", "downloads", "projects", "project", "code", "repo", "repos", "git", "dev", "tests", "council", "worktrees", "workspace", "main", "build"];

fn core(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_alphanumeric())
}

fn alnum(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase)
}

/// What stands before, inside and after a secret in one word: the values of its named secrets
/// (`TOKEN=x`, `{"user":"y","token":"x"}`), and the password of a login address.
fn secret_parts(word: &str) -> Option<Vec<(bool, &str)>> {
    let (mut out, mut from) = (vec![], 0);
    for (at, _) in word.match_indices(['=', ':']) {
        let name = word[from.min(at)..at].to_lowercase();
        if at < from || !secret_name(core(&name)) {
            continue;
        }
        let rest = &word[at + 1..];
        // Another name can follow. Any other sign can be a part of the value.
        let end = ["&", "\",", "',", "\\\","].iter().filter_map(|e| rest.find(e)).min().unwrap_or(rest.len());
        out.extend([(false, &word[from..at]), (true, &rest[..end])]);
        from = at + 1 + end;
    }
    if let Some(at) = word[from..].find("://").map(|i| from + i + 3) {
        // A password can have any sign but `/` in it, and people write that one too.
        let host = word[at..].rfind('@').map(|i| at + i);
        if let Some((host, sign)) = host.and_then(|h| Some((h, at + word[at..h].find(':')?))) {
            out.extend([(false, &word[from..sign]), (true, &word[sign + 1..host])]);
            from = host;
        }
    }
    if out.is_empty() {
        return None;
    }
    out.push((false, &word[from..]));
    Some(out)
}

impl Hidden {
    pub fn new(inside: Inside) -> Self {
        let open = inside.names.iter().chain(&inside.files).flat_map(|n| alnum(n)).collect();
        Self { inside, open, ..Default::default() }
    }

    /// Whether nothing in the texts was private.
    pub fn is_empty(&self) -> bool {
        self.whole.is_empty()
    }

    pub fn add(&mut self, text: &str) {
        // The path inside the repository is no private detail, only what is in front of it.
        for w in text.split_whitespace().filter(|w| private(w)) {
            if let Some((from, at)) = w.find(['/', '~']).and_then(|from| Some((from, self.inside.begins(&w[from..])?))).filter(|(_, at)| *at > 1) {
                self.hide(&Detail { word: w[from..from + at].into(), value: false });
            }
        }
        for detail in scan(&self.inside.shorten(text)).into_iter().filter_map(|p| p.hidden) {
            self.hide(&detail);
        }
    }

    fn hide(&mut self, detail: &Detail) {
        let word = unescaped(&detail.word);
        if core(&word).is_empty() {
            return;
        }
        let parts = secret_parts(&word);
        // A token or random text shows by itself that it is one.
        let secret = detail.value || !place(&word);
        for (value, part) in parts.unwrap_or_else(|| vec![(secret, &word)]) {
            if !value {
                self.words.extend(alnum(part).filter(|w| !secret_name(w)));
                continue;
            }
            let all: Vec<String> = alnum(part).collect();
            // Without its signs too, as somebody may quote it.
            self.secrets.extend(all.iter().cloned().chain([all.concat()]).filter(|w| !EVERYDAY.contains(&w.as_str()) && !secret_name(w) && !SCHEMES.contains(&w.as_str())));
        }
        self.whole.insert(core(&word).to_lowercase());
    }

    /// Whether this word is one of them or a piece of one.
    fn holds(&self, word: &str) -> bool {
        let word = unescaped(word);
        let w = core(&word).to_lowercase();
        let long = |w: &str| w.chars().count() >= 4;
        let one = |w: &String| w.chars().count() >= 3 && !EVERYDAY.contains(&w.as_str()) && !secret_name(w)
            && (self.words.contains(w) && !COMMON.contains(&w.as_str()) && !self.open.contains(w) || self.secrets.iter().any(|s| s == w || long(w) && s.contains(w.as_str()) || long(s) && w.contains(s.as_str())));
        let plain = w.chars().all(char::is_alphanumeric);
        let joined: String = alnum(&w).collect();
        alnum(&w).any(|p| one(&p)) || !plain && one(&joined)
            || !plain && self.whole.iter().any(|h| long(h) && w.contains(h.as_str()))
    }

    pub fn remove(&self, text: &str) -> String {
        let text = self.inside.safe(text);
        if self.is_empty() {
            return text;
        }
        let mut out = String::new();
        for piece in text.split_inclusive(char::is_whitespace) {
            let word = piece.trim_end();
            let start = word.find(char::is_alphanumeric).unwrap_or(word.len());
            // A path of the repository stays. What is in front of it and behind it is judged by itself.
            match self.inside.begins(&word[start..]).map(|at| start + at) {
                Some(at) => {
                    let end = at + word[at..].find([':', '#']).unwrap_or(word.len() - at);
                    out.push_str(&self.clean(&word[..at]));
                    out.push_str(&word[at..end]);
                    let rest = &word[end..];
                    let by_part: String = rest.split_inclusive([':', '#']).map(|p| self.clean(p)).collect();
                    out.push_str(&if by_part == rest { self.clean(rest) } else { by_part });
                }
                None => out.push_str(&self.clean(word)),
            }
            out.push_str(&piece[word.len()..]);
        }
        out
    }

    /// One word, or its middle withheld if it holds a detail.
    fn clean(&self, word: &str) -> String {
        if core(word).is_empty() || !self.holds(&word.replace(WITHHELD, "")) {
            return word.into();
        }
        word.replacen(core(word), WITHHELD, 1)
    }
}

fn secret_name(name: &str) -> bool {
    let name = name.replace(['-', ' '], "_");
    ["password", "passwort", "passwd", "passphrase", "pwd", "token", "secret", "api_key", "apikey", "private_key", "access_key", "secret_key", "privatekey", "accesskey", "secretkey",
        "credential", "credentials", "authorization", "cookie"].iter().any(|s| name.ends_with(s))
}

/// Whether a word is private for the folder or the address in it.
fn place(word: &str) -> bool {
    let low = word.to_lowercase();
    // Only from the root: `src/home/page.ts` is in the repository. Some systems keep the root's folders
    // in another one, and a container sees the computer's below `/run/host`.
    const ROOTS: [&str; 12] = ["/var", "/usr", "/export", "/sysroot", "/host", "/hostfs", "/rootfs", "/private", "/private/var", "/c", "/d", "/data"];
    let rooted = |at: usize| ROOTS.iter().any(|r| low[..at].strip_suffix(r).is_some_and(|b| b.chars().last().is_none_or(|c| !c.is_alphanumeric() && !matches!(c, '.' | '-' | '_'))));
    let folder = ["/run/host/", "/var/roothome/", "/cygdrive/", "/home/", "/users/", "/root/", "/run/media/", "/run/user/", "/mnt/", "/media/", "/volumes/", "\\users\\"].iter().any(|p| {
        low.match_indices(p).any(|(at, _)| low[..at].chars().last().is_none_or(|c| !c.is_alphanumeric() && !matches!(c, '.' | '-' | '_') || p.starts_with('\\') || low[..at].ends_with("file://")) || rooted(at))
    }) || word.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '~').starts_with("~/") || low.contains("=~/");
    let mail = word.match_indices('@').any(|(at, _)| {
        let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
        let user: String = word[..at].chars().rev().take_while(|c| part(*c)).collect();
        let host: String = word[at + 1..].chars().take_while(|c| part(*c)).collect();
        let end = host.trim_end_matches('.').rsplit('.').next().unwrap_or_default().to_lowercase();
        !user.is_empty() && user != "tig" && host.contains('.') && end.len() >= 2 && end.bytes().all(|b| b.is_ascii_alphabetic())
            && !matches!(end.as_str(), "png" | "jpg" | "jpeg" | "svg" | "webp" | "gif" | "avif" | "ico") && host.trim_end_matches('.') != "users.noreply.github.com"
    });
    // An address in a private network.
    let address = word.split(|c: char| !c.is_ascii_digit() && c != '.').any(|a| {
        let n: Vec<u8> = a.trim_matches('.').split('.').filter_map(|p| p.parse().ok()).collect();
        a.trim_matches('.').split('.').count() == 4 && matches!(n.as_slice(), [10, _, _, _] | [192, 168, _, _] | [172, 16..=31, _, _] | [100, 64..=127, _, _])
    });
    folder || mail || address
}

fn private(word: &str) -> bool {
    let low = word.to_lowercase();
    let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
    // `https://name:secret@host`
    let login = low.split_once("://").and_then(|(_, r)| r.split('/').next()).and_then(|h| h.rsplit_once('@')).is_some_and(|(user, _)| user.contains(':'));
    let token = ["ghp_", "gho_", "ghs_", "ghu_", "ghr_", "github_pat_", "sk-", "xoxb-", "xoxp-", "xoxa-", "akia", "asia", "glpat-", "npm_", "aiza", "eyj"].iter()
        .any(|p| low.match_indices(p).any(|(at, _)| low[at..].len() >= 16 && low[..at].chars().last().is_none_or(|c| !c.is_alphanumeric())));
    // Long random text. Commits and hashes are hexadecimal, and paths have separators.
    let random = bare.len() >= 32 && bare.bytes().all(|b| b.is_ascii_alphanumeric() || b"+=".contains(&b)) && !bare.bytes().all(|b| b.is_ascii_hexdigit())
        && bare.bytes().any(|b| b.is_ascii_digit()) && bare.bytes().any(|b| b.is_ascii_uppercase()) && bare.bytes().any(|b| b.is_ascii_lowercase());
    place(word) || login || token || random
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
