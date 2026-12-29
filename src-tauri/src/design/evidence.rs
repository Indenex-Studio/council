//! What GitHub says about the links of design records: issues, pull requests, commits and published
//! builds. Reads only, through the signed-in `gh`, only in the project's own repository, and only when a
//! view asks. A merge is never taken for a release: a release counts when it is published and its tag
//! contains the commit. Whatever couldn't be read is said to be unknown, never failed.

use crate::github::{board, check_repo, enabled, gh};
use crate::state::AppState;
use crate::store::now_ms;
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const MAX_LINKS: usize = 50;
const AT_ONCE: usize = 4;
const FRESH_MS: i64 = 5 * 60_000;
/// A failed read is asked again sooner, but not on every look at the page.
const RETRY_MS: i64 = 60_000;
/// Releases compared with one commit, and with all commits of one call.
const COMPARE_EACH: usize = 10;
const COMPARE_ALL: usize = 60;
const RELEASE_PAGE: usize = 100;
const KEEP: usize = 500;

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind { Issue, Pull, Commit, Release, Other }

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Access { Ok, Denied, Missing, Offline, Limited }

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub tag: String,
    pub url: String,
    pub published_at: String,
    pub prerelease: bool,
    /// The last sign of life, for a build that is replaced under the same tag.
    #[serde(skip)]
    touched_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub url: String,
    pub kind: Kind,
    pub access: Access,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board_status: Option<String>,
    /// Left out: not known. `null`: looked, none found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<Option<Release>>,
    pub checked_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Evidence {
    fn new(url: &str, kind: Kind, access: Access, message: Option<String>) -> Self {
        Self {
            url: url.into(), kind, access, title: None, state: None, number: None, head: None, merge_commit: None, checks: None,
            closed_at: None, labels: None, board_status: None, release: None, checked_at: now_ms(), message,
        }
    }
}

// ---- links ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Target { Issue(i64), Pull(i64), Commit(String), Release(String) }

impl Target {
    fn kind(&self) -> Kind {
        match self {
            Target::Issue(_) => Kind::Issue,
            Target::Pull(_) => Kind::Pull,
            Target::Commit(_) => Kind::Commit,
            Target::Release(_) => Kind::Release,
        }
    }
    /// The same thing under one name, whatever was behind it in the link.
    fn url(&self, repo: &str) -> String {
        match self {
            Target::Issue(n) => format!("https://github.com/{repo}/issues/{n}"),
            Target::Pull(n) => format!("https://github.com/{repo}/pull/{n}"),
            Target::Commit(sha) => format!("https://github.com/{repo}/commit/{sha}"),
            Target::Release(tag) => format!("https://github.com/{repo}/releases/tag/{}", encode(tag)),
        }
    }
}

fn encode(tag: &str) -> String {
    tag.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn decode(s: &str) -> Option<String> {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3).filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()))?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// What a link in this repository points at. Everything else is refused, before any request.
fn parse_link(repo: &str, url: &str) -> Result<Target, &'static str> {
    const OTHER: &str = "Council reads only issues, pull requests, commits and releases.";
    let rest = url.trim().strip_prefix("https://github.com/").ok_or("This isn't a GitHub link.")?;
    let path = rest.split(['?', '#']).next().unwrap_or("").trim_end_matches('/');
    let mut parts = path.splitn(3, '/');
    let own = format!("{}/{}", parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if !own.eq_ignore_ascii_case(repo) {
        return Err("This link is outside the project's own repository, so Council doesn't read it.");
    }
    let (what, id) = parts.next().and_then(|p| p.split_once('/')).ok_or(OTHER)?;
    let first = id.split('/').next().unwrap_or("");
    let number = || first.parse::<i64>().ok().filter(|n| *n > 0 && first.bytes().all(|b| b.is_ascii_digit())).ok_or(OTHER);
    match what {
        "issues" => number().map(Target::Issue),
        "pull" => number().map(Target::Pull),
        "commit" if (7..=40).contains(&first.len()) && first.bytes().all(|b| b.is_ascii_hexdigit()) => Ok(Target::Commit(first.to_lowercase())),
        // Git allows neither `..` nor control characters in a tag, so nothing can climb out of the path.
        "releases" => id.strip_prefix("tag/").and_then(decode)
            .filter(|t| !t.is_empty() && t.len() <= 200 && !t.contains("..") && !t.split('/').any(|s| s.is_empty() || s == ".") && !t.chars().any(char::is_control))
            .map(Target::Release).ok_or(OTHER),
        _ => Err(OTHER),
    }
}

// ---- failures ------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Failure {
    access: Access,
    message: String,
    /// It would be the same for every other link.
    all: bool,
}

fn failure(e: &anyhow::Error) -> Failure {
    let whole = format!("{e:#}");
    // Behind the command, whose arguments could contain any of these words.
    let text = if whole.starts_with("gh ") { whole.split_once(": ").map_or(whole.as_str(), |(_, t)| t) } else { &whole };
    let low = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    let (access, message, all) = if has(&["rate limit", "http 429", "abuse detection"]) {
        (Access::Limited, "GitHub's request limit is used up for now. Try again later.", true)
    } else if has(&["github features are off"]) {
        (Access::Denied, "GitHub features are off. Turn them on in Settings, under GitHub and backup.", true)
    } else if has(&["was not found on path", "is not an executable file", "program path must be absolute"]) {
        (Access::Denied, "GitHub's own program, gh, isn't set up on this computer.", true)
    } else if has(&["http 401", "bad credentials", "gh auth login", "not logged in"]) {
        (Access::Denied, "Council isn't signed in to GitHub. Sign in with “gh auth login”.", true)
    } else if has(&["http 404", "could not resolve to a", "no commit found for sha"]) {
        (Access::Missing, "Not found, or no access.", false)
    } else if has(&["http 403", "forbidden", "resource not accessible", "saml"]) {
        (Access::Denied, "GitHub refused access to this.", false)
    } else if has(&["error connecting to", "dial tcp", "no such host", "could not resolve host", "timeout", "timed out", "took too long", "deadline", "connection re", "unreachable", "tls handshake", "http 50"]) {
        (Access::Offline, "GitHub can't be reached.", true)
    } else {
        (Access::Offline, "GitHub couldn't be read.", false)
    };
    Failure { access, message: message.into(), all }
}

fn age(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    let (n, unit) = match minutes {
        0 => return "just now".into(),
        1..=59 => (minutes, "minute"),
        60..=1439 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

// ---- reading GitHub's answers --------------------------------------------------------------------------

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(String::from)
}

fn labels(v: &Value) -> Option<Vec<String>> {
    Some(v.as_array()?.iter().filter_map(|l| text(&l["name"])).collect())
}

/// One word for a commit's checks. Only the newest run of each check counts, as on GitHub's own page.
fn checks(rollup: &Value) -> Option<&'static str> {
    if rollup.is_null() {
        return None;
    }
    let mut newest: HashMap<(&str, &str), &Value> = HashMap::new();
    for c in rollup.as_array()? {
        let key = (c["workflowName"].as_str().unwrap_or(""), c["name"].as_str().or(c["context"].as_str()).unwrap_or(""));
        let started = |c: &Value| c["startedAt"].as_str().unwrap_or("").to_string();
        if newest.get(&key).is_none_or(|old| started(old) <= started(c)) {
            newest.insert(key, c);
        }
    }
    if newest.is_empty() {
        return Some("none");
    }
    let result = |c: &Value| match (c["status"].as_str(), c["conclusion"].as_str(), c["state"].as_str()) {
        (_, _, Some("SUCCESS")) => "passed",
        (_, _, Some("FAILURE" | "ERROR")) => "failed",
        (_, _, Some(_)) => "pending",
        (Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL" | "SKIPPED"), _) => "passed",
        (Some("COMPLETED"), _, _) => "failed",
        _ => "pending",
    };
    let all: HashSet<&str> = newest.values().map(|c| result(c)).collect();
    ["failed", "pending", "passed"].into_iter().find(|r| all.contains(r))
}

#[derive(Debug, Default)]
struct Releases {
    /// Published ones only, oldest first.
    list: Vec<Release>,
    /// There are older ones than were read.
    more: bool,
}

fn parse_releases(v: &Value) -> Result<Releases> {
    let all = v.as_array().context("GitHub's list of releases can't be read")?;
    let mut list: Vec<Release> = all.iter().filter_map(published).collect();
    list.sort_by(|a, b| a.published_at.cmp(&b.published_at));
    Ok(Releases { list, more: all.len() >= RELEASE_PAGE })
}

/// A release that players can get: published, and not a draft.
fn published(v: &Value) -> Option<Release> {
    if v["draft"] != false {
        return None;
    }
    let published_at = text(&v["published_at"])?;
    let touched_at = text(&v["updated_at"]).filter(|t| *t > published_at).unwrap_or_else(|| published_at.clone());
    Some(Release { tag: text(&v["tag_name"])?, url: text(&v["html_url"])?, published_at, prerelease: v["prerelease"] == true, touched_at })
}

/// A tag without a number, such as "nightly", usually moves to each new build and keeps its first date.
fn rolling(tag: &str) -> bool {
    !tag.bytes().any(|b| b.is_ascii_digit())
}

/// Which releases to compare with a commit from `after`, and whether those are all that could contain it.
/// Both are GitHub's UTC times, which sort as text.
fn candidates<'a>(releases: &'a Releases, after: &str) -> (Vec<&'a Release>, bool) {
    let later: Vec<&Release> = releases.list.iter().filter(|r| r.touched_at.as_str() >= after || rolling(&r.tag)).collect();
    let complete = !releases.more || releases.list.iter().any(|r| r.published_at.as_str() < after);
    if later.len() <= COMPARE_EACH {
        return (later, complete);
    }
    // The first builds after the change most likely have it. The newest ones catch a change that waited.
    let newest = later.len() - 2;
    (later[..COMPARE_EACH - 2].iter().chain(&later[newest..]).copied().collect(), false)
}

// ---- one call ------------------------------------------------------------------------------------------

struct Reader<'a> {
    st: &'a AppState,
    repo: &'a str,
    /// Read once, and only when a merged change needs it.
    releases: tokio::sync::OnceCell<Result<Releases, String>>,
    compares: std::sync::atomic::AtomicUsize,
    /// The failure that ended the call for the links that weren't read yet.
    stopped: Mutex<Option<Failure>>,
}

impl Reader<'_> {
    async fn json(&self, args: &[&str]) -> Result<Value> {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let out = tokio::time::timeout(Duration::from_secs(25), gh(self.st, &args)).await.context("gh took too long")??;
        Ok(serde_json::from_str(&out)?)
    }
    async fn api(&self, route: &str) -> Result<Value> {
        self.json(&["api", &format!("repos/{}/{route}", self.repo), "--method", "GET"]).await
    }

    async fn link(&self, target: &Target) -> Result<Evidence, Failure> {
        if let Some(f) = self.stopped.lock().unwrap().clone() {
            return Err(f);
        }
        let read = match target {
            Target::Issue(n) => self.issue(*n).await,
            Target::Pull(n) => self.pull(*n).await,
            Target::Commit(sha) => self.commit(sha).await,
            Target::Release(tag) => self.release(tag).await,
        };
        read.map_err(|e| {
            let f = failure(&e);
            if f.all {
                self.stopped.lock().unwrap().get_or_insert_with(|| f.clone());
            }
            f
        })
    }

    async fn issue(&self, n: i64) -> Result<Evidence> {
        let v = self.api(&format!("issues/{n}")).await?;
        // GitHub answers for a pull request here too.
        if v["pull_request"].is_object() {
            return self.pull(n).await;
        }
        let mut e = Evidence::new("", Kind::Issue, Access::Ok, None);
        e.title = text(&v["title"]);
        e.state = text(&v["state"]);
        e.number = v["number"].as_i64();
        e.closed_at = text(&v["closed_at"]);
        e.labels = labels(&v["labels"]);
        Ok(e)
    }

    async fn pull(&self, n: i64) -> Result<Evidence> {
        const FIELDS: &str = "title,state,number,headRefOid,mergeCommit,mergedAt,closedAt,labels";
        let url = Target::Pull(n).url(self.repo);
        let v = match self.json(&["pr", "view", &url, "--json", &format!("{FIELDS},statusCheckRollup")]).await {
            // Some sign-ins may read pull requests but not their checks. The rest is still worth showing.
            Err(e) if failure(&e).access == Access::Denied && !failure(&e).all => self.json(&["pr", "view", &url, "--json", FIELDS]).await?,
            read => read?,
        };
        let mut e = Evidence::new("", Kind::Pull, Access::Ok, None);
        e.title = text(&v["title"]);
        e.state = text(&v["state"]).map(|s| s.to_lowercase());
        e.number = v["number"].as_i64();
        e.head = text(&v["headRefOid"]);
        e.closed_at = text(&v["closedAt"]);
        e.labels = labels(&v["labels"]);
        e.checks = checks(&v["statusCheckRollup"]);
        if e.state.as_deref() == Some("merged") {
            e.merge_commit = text(&v["mergeCommit"]["oid"]);
            if let (Some(sha), Some(at)) = (e.merge_commit.clone(), text(&v["mergedAt"])) {
                self.find_release(&mut e, &sha, &at).await;
            }
        }
        Ok(e)
    }

    async fn commit(&self, sha: &str) -> Result<Evidence> {
        let v = self.api(&format!("commits/{sha}")).await?;
        let mut e = Evidence::new("", Kind::Commit, Access::Ok, None);
        e.title = v["commit"]["message"].as_str().and_then(|m| m.lines().next()).map(String::from);
        e.head = text(&v["sha"]);
        if let (Some(sha), Some(at)) = (e.head.clone(), text(&v["commit"]["committer"]["date"])) {
            self.find_release(&mut e, &sha, &at).await;
        }
        Ok(e)
    }

    async fn release(&self, tag: &str) -> Result<Evidence> {
        let v = self.api(&format!("releases/tags/{}", encode(tag))).await?;
        let mut e = Evidence::new("", Kind::Release, Access::Ok, None);
        e.title = text(&v["name"]).or_else(|| Some(tag.into()));
        e.release = Some(published(&v));
        e.message = match &e.release {
            Some(None) => Some("This release is a draft. It isn't published.".into()),
            _ => (v["prerelease"] == true).then(|| "Published as a pre-release.".into()),
        };
        Ok(e)
    }

    /// Looks for a published release whose tag contains the commit. Sets `release` only when the answer is
    /// certain, and says so when it isn't.
    async fn find_release(&self, e: &mut Evidence, sha: &str, after: &str) {
        let unknown = |why: &str| Some(format!("Whether a published build contains this isn't known. {why}"));
        let releases = self.releases.get_or_init(|| async {
            let v = self.api(&format!("releases?per_page={RELEASE_PAGE}")).await.map_err(|e| failure(&e).message)?;
            parse_releases(&v).map_err(|e| e.to_string())
        }).await;
        let releases = match releases {
            Ok(r) => r,
            Err(why) => return e.message = unknown(why),
        };
        let (list, mut complete) = candidates(releases, after);
        let mut why = "There are more builds than Council compares.".to_string();
        // A full release says more than a pre-release, so the search goes on after one of those.
        let mut early = None;
        for r in list {
            if early.is_some() && r.prerelease {
                continue;
            }
            if self.compares.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= COMPARE_ALL {
                complete = false;
                break;
            }
            match self.api(&format!("compare/{sha}...{}?per_page=1", encode(&r.tag))).await {
                Ok(v) => match v["status"].as_str() {
                    Some("ahead" | "identical") if r.prerelease => early = Some(r.clone()),
                    Some("ahead" | "identical") => return e.release = Some(Some(r.clone())),
                    Some("behind" | "diverged") => {}
                    _ => (complete, why) = (false, "GitHub's answer can't be read.".into()),
                },
                Err(err) => {
                    let f = failure(&err);
                    (complete, why) = (false, f.message);
                    if f.all {
                        break;
                    }
                }
            }
        }
        if early.is_some() {
            return e.release = Some(early);
        }
        if complete { e.release = Some(None) } else { e.message = unknown(&why) }
    }
}

struct Kept {
    /// The last answer that came through.
    good: Option<Evidence>,
    /// Why the newest try failed.
    failed: Option<Failure>,
    asked: i64,
}

/// By project, then by the link's plain form. Gone when Council closes.
static CACHE: LazyLock<Mutex<HashMap<String, HashMap<String, Kept>>>> = LazyLock::new(Default::default);

impl Kept {
    fn fresh(&self, now: i64) -> bool {
        now - self.asked < if self.failed.is_some() { RETRY_MS } else { FRESH_MS }
    }
    fn show(&self, kind: Kind, now: i64) -> Evidence {
        match (&self.good, &self.failed) {
            (Some(good), None) => good.clone(),
            (Some(good), Some(f)) => Evidence { access: f.access, message: Some(format!("{} This is what GitHub said {}.", f.message, age(now - good.checked_at))), ..good.clone() },
            (None, Some(f)) => Evidence { checked_at: self.asked, ..Evidence::new("", kind, f.access, Some(f.message.clone())) },
            (None, None) => Evidence::new("", kind, Access::Missing, None),
        }
    }
}

pub async fn evidence(st: &AppState, project_id: &str, urls: Vec<String>, refresh: bool) -> Result<Vec<Evidence>> {
    if urls.len() > MAX_LINKS {
        bail!("At most {MAX_LINKS} links at once");
    }
    let project = st.store.project(project_id)?;
    let repo = project.github_repo.as_deref().map(str::trim).filter(|r| !r.is_empty() && check_repo(r).is_ok() && !r.split('/').any(|s| matches!(s, "." | "..")));
    let targets: Vec<Result<Target, &str>> = urls.iter().map(|u| match repo {
        Some(repo) => parse_link(repo, u),
        None => Err("This project has no GitHub repository. Set it in the project's settings."),
    }).collect();
    if let Some(repo) = repo {
        let now = now_ms();
        let mut ask: Vec<(String, Target)> = Vec::new();
        {
            let cache = CACHE.lock().unwrap();
            let kept = cache.get(project_id);
            for t in targets.iter().flatten() {
                let key = t.url(repo);
                let known = !refresh && kept.and_then(|k| k.get(&key)).is_some_and(|k| k.fresh(now));
                if !known && !ask.iter().any(|(k, _)| *k == key) {
                    ask.push((key, t.clone()));
                }
            }
        }
        if !ask.is_empty() {
            let reader = Reader { st, repo, releases: Default::default(), compares: Default::default(), stopped: Mutex::new(enabled(st).err().map(|e| failure(&e))) };
            let mut work = Vec::new();
            for (key, target) in &ask {
                let reader = &reader;
                work.push(async move { (key.clone(), reader.link(target).await) });
            }
            let answers: Vec<_> = futures_util::stream::iter(work).buffered(AT_ONCE).collect().await;
            let mut cache = CACHE.lock().unwrap();
            let kept = cache.entry(project_id.to_string()).or_default();
            let asked = now_ms();
            for (key, answer) in answers {
                let old = kept.remove(&key).and_then(|k| k.good);
                kept.insert(key, match answer {
                    Ok(good) => Kept { good: Some(good), failed: None, asked },
                    Err(f) => Kept { good: old, failed: Some(f), asked },
                });
            }
            while kept.len() > KEEP {
                let Some(oldest) = kept.iter().min_by_key(|(_, k)| k.asked).map(|(u, _)| u.clone()) else { break };
                kept.remove(&oldest);
            }
        }
    }
    // Council's own copy of the board, as the Board page last read it.
    let cards = match project.board.as_deref().and_then(|b| board::parse_ref(b).ok()) {
        Some((owner, number)) => board::cached(st, project_id).ok().flatten().filter(|b| b.owner.eq_ignore_ascii_case(&owner) && b.number == number).map(|b| b.cards).unwrap_or_default(),
        None => vec![],
    };
    let cache = CACHE.lock().unwrap();
    let kept = cache.get(project_id);
    let now = now_ms();
    Ok(urls.iter().zip(targets).map(|(url, target)| {
        let (Ok(target), Some(repo)) = (&target, repo) else {
            return Evidence::new(url, Kind::Other, Access::Missing, target.err().map(String::from));
        };
        let key = target.url(repo);
        let mut e = match kept.and_then(|k| k.get(&key)) {
            Some(k) => k.show(target.kind(), now),
            None => Evidence::new("", target.kind(), Access::Offline, Some("GitHub couldn't be read.".into())),
        };
        e.url = url.clone();
        e.board_status = cards.iter().find(|c| c.url.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(&key))).and_then(|c| c.status.clone());
        e
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{paths::Paths, settings::Settings, store::{ProjectInput, Store}};
    use serde_json::json;
    use std::path::Path;

    /// A `gh` that answers by the shell pattern its arguments match, and writes down each call.
    fn answer(dir: &Path, cases: &[(&str, &str)]) {
        use std::os::unix::fs::PermissionsExt;
        let arms: String = cases.iter().enumerate().map(|(i, (pattern, out))| {
            if let Some(error) = out.strip_prefix("!") {
                return format!("  {pattern}) echo '{error}' >&2; exit 1 ;;\n");
            }
            std::fs::write(dir.join(format!("out{i}")), out).unwrap();
            format!("  {pattern}) cat '{}' ;;\n", dir.join(format!("out{i}")).display())
        }).collect();
        let script = format!("#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$*\" in\n{arms}  *) echo 'gh: Not Found (HTTP 404)' >&2; exit 1 ;;\nesac\n", dir.join("log").display());
        let new = dir.join("gh.new");
        std::fs::write(&new, script).unwrap();
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(new, dir.join("gh")).unwrap();
    }
    fn calls(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("log")).unwrap_or_default().lines().map(String::from).collect()
    }
    fn state(dir: &Path) -> (AppState, String) {
        let p = Paths::under(&dir.join("home"));
        p.ensure().unwrap();
        let mut s = Settings::default();
        s.github_enabled = true;
        s.gh_path = dir.join("gh").to_string_lossy().into();
        let st = AppState::new(p, Store::in_memory().unwrap(), s);
        let id = st.store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), github_repo: Some("X/H".into()), board: Some("X/1".into()), ..Default::default() }).unwrap().id;
        (st, id)
    }
    fn pr(state: &str) -> String {
        json!({ "title": "Gate", "state": state, "number": 12, "headRefOid": "a".repeat(40), "mergeCommit": if state == "MERGED" { json!({ "oid": "b".repeat(40) }) } else { Value::Null },
            "mergedAt": "2026-12-01T10:00:00Z", "closedAt": null, "labels": [{ "name": "quest" }], "statusCheckRollup": [{ "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS" }] }).to_string()
    }
    fn rel(tag: &str, at: &str, draft: bool) -> Value {
        json!({ "tag_name": tag, "html_url": format!("https://github.com/X/H/releases/tag/{tag}"), "published_at": if draft { Value::Null } else { json!(at) }, "draft": draft })
    }
    const PULL: &str = "https://github.com/X/H/pull/12";

    #[test]
    fn links() {
        let p = |u: &str| parse_link("X/H", u);
        assert_eq!(p("https://github.com/x/h/issues/5#issuecomment-1"), Ok(Target::Issue(5)));
        assert_eq!(p("https://github.com/X/H/pull/12/files?w=1"), Ok(Target::Pull(12)));
        assert_eq!(p("https://github.com/X/H/commit/ABCDEF1"), Ok(Target::Commit("abcdef1".into())));
        assert_eq!(p("https://github.com/X/H/releases/tag/game%2Fv1%2B2"), Ok(Target::Release("game/v1+2".into())));
        assert_eq!(Target::Release("game/v1+2".into()).url("X/H"), "https://github.com/X/H/releases/tag/game/v1%2B2");
        for bad in ["http://github.com/X/H/issues/5", "https://github.com.evil.org/X/H/issues/5", "https://github.com/X/Other/issues/5", "https://github.com/X/H", "https://github.com/X/H/issues/0", "https://github.com/X/H/issues/+5",
            "https://github.com/X/H/issues/5a", "https://github.com/X/H/commit/xyz1234", "https://github.com/X/H/actions/runs/5", "https://github.com/X/H/releases/tag/../../issues", "https://github.com/X/H/releases/tag/%2e%2e/x", "https://github.com/X/H/releases/tag/a%0Ab", "https://github.com/X/H/releases", "--repo"] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn check_summary() {
        let run = |name: &str, status: &str, conclusion: &str, at: &str| json!({ "name": name, "status": status, "conclusion": conclusion, "startedAt": at });
        assert_eq!(checks(&Value::Null), None, "not known");
        assert_eq!(checks(&json!([])), Some("none"));
        assert_eq!(checks(&json!([run("a", "COMPLETED", "SUCCESS", ""), run("b", "COMPLETED", "SKIPPED", "")])), Some("passed"));
        assert_eq!(checks(&json!([run("a", "COMPLETED", "SUCCESS", ""), run("b", "IN_PROGRESS", "", "")])), Some("pending"));
        assert_eq!(checks(&json!([run("a", "QUEUED", "", ""), run("b", "COMPLETED", "TIMED_OUT", "")])), Some("failed"));
        assert_eq!(checks(&json!([run("a", "COMPLETED", "FAILURE", "1"), run("a", "COMPLETED", "SUCCESS", "2")])), Some("passed"), "a repeated run replaces the old one");
        assert_eq!(checks(&json!([{ "context": "ci", "state": "ERROR" }])), Some("failed"));
        assert_eq!(checks(&json!([{ "context": "ci", "state": "EXPECTED" }])), Some("pending"));
    }

    #[test]
    fn failures() {
        let f = |s: &str| failure(&anyhow::anyhow!("gh api repos/X/H: {s}")).access;
        assert_eq!(f("gh: Not Found (HTTP 404)"), Access::Missing);
        assert_eq!(f("GraphQL: Could not resolve to a PullRequest with the number of 9."), Access::Missing);
        assert_eq!(f("gh: API rate limit exceeded for user ID 1. (HTTP 403)"), Access::Limited);
        assert_eq!(f("gh: Forbidden (HTTP 403)"), Access::Denied);
        assert_eq!(f("To get started with GitHub CLI, please run:  gh auth login"), Access::Denied);
        assert_eq!(f("error connecting to api.github.com"), Access::Offline);
        assert_eq!(failure(&anyhow::anyhow!("gh api repos/X/timeout: gh: Not Found (HTTP 404)")).access, Access::Missing, "the command's own words don't count");
    }

    #[test]
    fn which_releases_to_compare() {
        let many = Releases { list: (10..30).map(|d| Release { tag: format!("v{d}"), url: "u".into(), published_at: format!("2026-12-{d}T00:00:00Z"), prerelease: false, touched_at: format!("2026-12-{d}T00:00:00Z") }).collect(), more: false };
        let (few, complete) = candidates(&many, "2026-12-25T00:00:00Z");
        assert_eq!((few.len(), complete), (5, true));
        let (some, complete) = candidates(&many, "2026-12-11T00:00:00Z");
        assert_eq!((some.len(), some[0].tag.as_str(), some[9].tag.as_str(), complete), (10, "v11", "v29", false));
        assert!(!candidates(&Releases { more: true, ..many }, "2026-12-01T00:00:00Z").1);
    }

    #[tokio::test]
    async fn a_merge_is_not_a_release() {
        let t = tempfile::tempdir().unwrap();
        let (st, id) = state(t.path());
        // One build from before the merge, a draft, and one from a branch without the change.
        let releases = json!([rel("v3", "", true), rel("v2", "2026-12-05T00:00:00Z", false), rel("v1", "2026-11-01T00:00:00Z", false)]).to_string();
        answer(t.path(), &[("pr\\ view*", &pr("MERGED")), ("*releases?per_page*", &releases), ("*compare/*", r#"{"status":"diverged"}"#)]);
        let e = &evidence(&st, &id, vec![PULL.into()], false).await.unwrap()[0];
        assert_eq!((e.access, e.state.as_deref(), e.checks, &e.release), (Access::Ok, Some("merged"), Some("passed"), &Some(None)));
        let v = serde_json::to_value(e).unwrap();
        assert!(v["release"].is_null() && v.as_object().unwrap().contains_key("release"));
        assert_eq!((&v["kind"], &v["mergeCommit"]), (&json!("pull"), &json!("b".repeat(40))));
        assert!(!v.as_object().unwrap().contains_key("closedAt") && !v.as_object().unwrap().contains_key("boardStatus"));
        let log = calls(t.path());
        assert_eq!(log.iter().filter(|l| l.contains("compare/")).count(), 1, "{log:?}");
        assert!(log.iter().any(|l| l.contains(&format!("compare/{}...v2", "b".repeat(40)))), "{log:?}");
        // The next build has it.
        answer(t.path(), &[("pr\\ view*", &pr("MERGED")), ("*releases?per_page*", &releases), ("*compare/*", r#"{"status":"ahead"}"#)]);
        let e = &evidence(&st, &id, vec![PULL.into()], true).await.unwrap()[0];
        assert_eq!(e.release.clone().flatten().unwrap().tag, "v2");
    }

    #[tokio::test]
    async fn pre_releases_and_builds_whose_tag_moves() {
        let t = tempfile::tempdir().unwrap();
        let (st, id) = state(t.path());
        let with = |mut r: Value, more: Value| { r.as_object_mut().unwrap().extend(more.as_object().unwrap().clone()); r };
        let ask = |releases: Value, compare: &[(&str, &str)]| {
            let mut cases = vec![("pr\\ view*".to_string(), pr("MERGED")), ("*releases?per_page*".into(), releases.to_string())];
            cases.extend(compare.iter().map(|(tag, status)| (format!("*compare/*...{tag}?*"), json!({ "status": status }).to_string())));
            answer(t.path(), &cases.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect::<Vec<_>>());
        };
        let got = async || evidence(&st, &id, vec![PULL.into()], true).await.unwrap().remove(0).release.unwrap().map(|r| (r.tag, r.prerelease));
        let beta = with(rel("v2-beta", "2026-12-05T00:00:00Z", false), json!({ "prerelease": true }));
        ask(json!([beta]), &[("v2-beta", "ahead")]);
        assert_eq!(got().await, Some(("v2-beta".into(), true)));
        ask(json!([beta, rel("v2", "2026-12-09T00:00:00Z", false)]), &[("v2-beta", "ahead"), ("v2", "ahead")]);
        assert_eq!(got().await, Some(("v2".into(), false)), "the full release says more");
        // Published before the merge, and moved since.
        ask(json!([rel("nightly", "2026-11-01T00:00:00Z", false)]), &[("nightly", "ahead")]);
        assert_eq!(got().await, Some(("nightly".into(), false)));
        ask(json!([with(rel("build1", "2026-11-01T00:00:00Z", false), json!({ "updated_at": "2026-12-06T00:00:00Z" }))]), &[("build1", "identical")]);
        assert_eq!(got().await, Some(("build1".into(), false)));
    }

    #[tokio::test]
    async fn an_unread_comparison_is_unknown() {
        let t = tempfile::tempdir().unwrap();
        let (st, id) = state(t.path());
        answer(t.path(), &[("pr\\ view*", &pr("MERGED")), ("*releases?per_page*", &json!([rel("v2", "2026-12-05T00:00:00Z", false)]).to_string())]);
        let e = &evidence(&st, &id, vec![PULL.into()], false).await.unwrap()[0];
        assert_eq!((e.access, &e.release), (Access::Ok, &None));
        assert!(!serde_json::to_value(e).unwrap().as_object().unwrap().contains_key("release"));
        assert!(e.message.as_deref().unwrap().contains("isn't known"));
    }

    #[tokio::test]
    async fn keeps_the_last_answer_and_reads_only_this_project() {
        let t = tempfile::tempdir().unwrap();
        let (st, id) = state(t.path());
        answer(t.path(), &[("pr\\ view*", &pr("OPEN"))]);
        let other = "https://github.com/X/Other/pull/1".to_string();
        let both = vec![PULL.to_string(), other.clone(), PULL.to_string() + "/files"];
        let e = evidence(&st, &id, both.clone(), false).await.unwrap();
        assert_eq!((e[0].access, e[1].access, e[1].kind, e[2].title.as_deref()), (Access::Ok, Access::Missing, Kind::Other, Some("Gate")));
        assert_eq!((e[1].url.as_str(), e[2].url.as_str()), (both[1].as_str(), both[2].as_str()));
        evidence(&st, &id, both, false).await.unwrap();
        assert_eq!(calls(t.path()).len(), 1, "one link, read once: {:?}", calls(t.path()));
        // Another project never sees this one's answers.
        let elsewhere = st.store.create_project(&ProjectInput { name: "Q".into(), short: "q".into(), github_repo: Some("X/Other".into()), ..Default::default() }).unwrap().id;
        assert_eq!(evidence(&st, &elsewhere, vec![PULL.into()], false).await.unwrap()[0].title, None);
        // Offline: the old answer stays, with its age.
        answer(t.path(), &[("*", "!error connecting to api.github.com")]);
        CACHE.lock().unwrap().get_mut(&id).unwrap().values_mut().for_each(|k| k.good.as_mut().unwrap().checked_at -= 3 * 3_600_000);
        let e = &evidence(&st, &id, vec![PULL.into()], true).await.unwrap()[0];
        assert_eq!((e.access, e.title.as_deref()), (Access::Offline, Some("Gate")));
        assert!(e.message.as_deref().unwrap().contains("3 hours ago"), "{:?}", e.message);
        assert!(evidence(&st, &id, vec![PULL.into(); 51], false).await.is_err());
    }

    #[tokio::test]
    async fn stops_asking_when_nothing_can_answer() {
        let t = tempfile::tempdir().unwrap();
        let (st, id) = state(t.path());
        answer(t.path(), &[("*", "!gh: API rate limit exceeded (HTTP 403)")]);
        let urls: Vec<String> = (1..=40).map(|n| format!("https://github.com/X/H/issues/{n}")).collect();
        let e = evidence(&st, &id, urls.clone(), false).await.unwrap();
        assert!(e.iter().all(|e| e.access == Access::Limited && e.kind == Kind::Issue));
        assert!(calls(t.path()).len() <= AT_ONCE);
        st.settings.write().unwrap().github_enabled = false;
        let before = calls(t.path()).len();
        let e = evidence(&st, &id, urls, true).await.unwrap();
        assert!(e.iter().all(|e| e.access == Access::Denied && e.message.as_deref().unwrap().contains("off")));
        assert_eq!(calls(t.path()).len(), before);
    }

    #[tokio::test]
    async fn issues_commits_releases_and_the_board() {
        let t = tempfile::tempdir().unwrap();
        let (st, id) = state(t.path());
        let sha = "c".repeat(40);
        answer(t.path(), &[
            ("*issues/5\\ *", r#"{"title":"Idea","state":"closed","number":5,"closed_at":"2026-12-02T00:00:00Z","labels":[{"name":"design"}]}"#),
            ("*issues/12\\ *", r#"{"title":"Gate","pull_request":{}}"#),
            ("pr\\ view*", &pr("OPEN")),
            ("*commits/*", &json!({ "sha": sha, "commit": { "message": "Shut the gate\n\nMore", "committer": { "date": "2026-12-01T00:00:00Z" } } }).to_string()),
            ("*releases?per_page*", "[]"),
            ("*releases/tags/v2\\ *", &rel("v2", "2026-12-05T00:00:00Z", false).to_string()),
        ]);
        let card = |url: &str| json!({ "id": "i", "kind": "issue", "number": 5, "title": "Idea", "state": "OPEN", "url": url, "repo": "X/H", "assignees": [], "labels": [], "status": "Doing", "updated_at": "" });
        st.store.set_board_cache(&id, &json!({ "owner": "X", "number": 1, "title": "B", "url": "u", "project_id": "x", "status_field_id": null, "columns": [], "cards": [card("https://github.com/X/H/issues/5")] }).to_string()).unwrap();
        let u = |s: &str| format!("https://github.com/X/H/{s}");
        let e = evidence(&st, &id, vec![u("issues/5"), u("issues/12"), u("commit/ccccccc"), u("releases/tag/v2")], false).await.unwrap();
        assert_eq!((e[0].kind, e[0].state.as_deref(), e[0].board_status.as_deref(), &e[0].release), (Kind::Issue, Some("closed"), Some("Doing"), &None));
        assert_eq!((e[1].kind, e[1].state.as_deref(), &e[1].board_status), (Kind::Pull, Some("open"), &None));
        assert_eq!((e[2].title.as_deref(), &e[2].release), (Some("Shut the gate"), &Some(None)));
        assert_eq!(e[3].release.clone().flatten().unwrap().tag, "v2");
        assert!(calls(t.path()).iter().all(|l| l.starts_with("pr view ") || l.ends_with("--method GET")), "reads only");
    }
}
