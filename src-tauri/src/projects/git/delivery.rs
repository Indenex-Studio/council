//! Offline delivery accounting. Use the same target and snapshot for both counts.
use super::{git, valid_sha};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Delivery {
    pub uncommitted: bool,
    /// Unknown for legacy workers or incomplete ancestry. Never infer zero from a Git error.
    pub commits: Option<i64>,
    pub unpushed: Option<i64>,
    /// Whether this checkout tracks the remote worker branch. None if lookup failed.
    pub pushed: Option<bool>,
}

pub fn delivery(wt: &Path, branch: &str, base: &str, start: Option<&str>) -> Result<Delivery> {
    delivery_with_refs(wt, branch, base, start, |args| git(wt, args))
}

// for-each-ref silently omits dangling symbolic refs. Only accept an
// omission after an exact lookup, which also detects a concurrently added ref.
fn confirm_missing(wt: &Path, name: &str) -> Result<()> {
    if let Some((device, path)) = wt.to_str().and_then(crate::devices::split) {
        return crate::devices::confirm_missing_ref(device, path, name);
    }
    for args in crate::devices::missing_ref_probes(name) {
        let out = std::process::Command::new("git").arg("-C").arg(wt)
            .args(args).env("GIT_NO_LAZY_FETCH", "1").output()?;
        crate::devices::require_missing_ref(out.status.code(), &out.stdout, &String::from_utf8_lossy(&out.stderr))?;
    }
    Ok(())
}

fn delivery_with_refs(
    wt: &Path, branch: &str, base: &str, start: Option<&str>,
    read_refs: impl FnOnce(&[&str]) -> Result<String>,
) -> Result<Delivery> {
    let status = git(wt, &["status", "--porcelain=v2", "--untracked-files=normal", "--branch", "--no-ahead-behind"])?;
    let field = |prefix: &str| status.lines().find_map(|s| s.strip_prefix(prefix));
    // A switched, detached or unborn HEAD still has observable worktree state.
    // Only failure of status itself should prevent a dirty-worktree warning.
    let uncommitted = status.lines().any(|s| !s.starts_with("# "));
    let mut result = Delivery { uncommitted, commits: None, unpushed: None, pushed: None };

    // Sort the checked-out branch (*) after all other refs (space).
    // This gives a terminal record even on Git without --include-root-refs.
    if base.is_empty() || field("# branch.head ") != Some(branch) {
        return Ok(result);
    }
    let current = format!("refs/heads/{branch}");
    let Some(head) = field("# branch.oid ").filter(|s| valid_sha(s)) else { return Ok(result) };
    let local = format!("refs/heads/{base}");
    let upstream = format!("refs/remotes/origin/{base}");
    let published = format!("refs/remotes/origin/{branch}");
    // Requesting objecttype makes Git resolve every listed object. A
    // missing object fails enumeration. Blobs, trees and tags cannot serve
    // as commit boundaries even if rev-list would silently tolerate them.
    let Ok(refs) = read_refs(&[
        "for-each-ref", "--sort=HEAD", "--format=%(HEAD)%(refname) %(objectname) %(objecttype)",
        &current, &local, &upstream, &published,
    ]) else {
        return Ok(result);
    };
    let Some(refs) = refs.strip_suffix(&format!("*{current} {head} commit\n")) else { return Ok(result) };
    if !refs.is_empty() && !refs.ends_with('\n') {
        return Ok(result);
    }
    let mut commits = std::collections::HashMap::new();
    commits.insert(current.as_str(), head);
    for line in refs.lines() {
        let Some((name, sha)) = line.strip_prefix(' ').and_then(|s| s.strip_suffix(" commit")).and_then(|s| s.split_once(' ')) else {
            return Ok(result);
        };
        if !name.starts_with("refs/") || !valid_sha(sha) || commits.insert(name, sha).is_some() {
            return Ok(result);
        }
    }
    let lookup = |name: &str| commits.get(name).copied();
    for name in [&published, &upstream, &local] {
        if lookup(name).is_none() && confirm_missing(wt, name).is_err() {
            return Ok(result);
        }
    }
    let pushed = lookup(&published);
    result.pushed = Some(pushed.is_some());
    if let Some(start) = start.filter(|s| valid_sha(s)) {
        let count = |published| count_work(wt, branch, base, head, start, lookup(&local), lookup(&upstream), published).ok();
        result.commits = count(None);
        // A published import can be ambiguous for the total but irrelevant to a
        // later unpublished commit. Apply the publication boundary before attribution.
        result.unpushed = match pushed {
            None => result.commits,
            Some(sha) if sha == head || result.commits == Some(0) => Some(0),
            Some(sha) => count(Some(sha)),
        };
    }
    Ok(result)
}

fn count_work(wt: &Path, branch: &str, base_name: &str, head: &str, start: &str, local: Option<&str>, upstream: Option<&str>, published: Option<&str>) -> Result<i64> {
    if head == start {
        return Ok(0);
    }
    ensure!(git(wt, &["rev-parse", "--is-shallow-repository"])?.trim() == "false", "Incomplete history");
    // A rewritten or unrelated branch cannot safely be attributed to this worker.
    git(wt, &["merge-base", "--is-ancestor", start, head])?;
    let mut args = vec!["rev-list", head, "--not", start];
    args.extend(upstream);
    args.extend(published);
    ensure!(local.is_some() || upstream.is_some(), "No base ancestry available");
    if upstream.is_none() {
        // Local refs alone cannot account for every side of an unpublished merge.
        let mut merges = args.clone();
        merges.extend(["--merges", "-1"]);
        let merges = git(wt, &merges)?;
        ensure!(merges.trim().is_empty(), "Missing remote merge ancestry");
    }
    let history = git(wt, &args)?;
    let mut work: HashSet<_> = history.lines().collect();
    if work.is_empty() {
        return Ok(0);
    }
    // A base rewrite can remove *all* overlap. Check the worker's history even
    // when the two current base refs coincide or point back at the launch SHA.
    let movements = recorded_commits(wt, branch, base_name, start, head, &work)?;
    let unique_history = if let Some(base) = local.filter(|b| Some(*b) != upstream && *b != start) {
        let mut exclusions = args.clone();
        exclusions.push(base);
        git(wt, &exclusions)?
    } else {
        history.clone()
    };
    let unique: HashSet<_> = unique_history.lines().collect();
    ensure!(!movements.base_tips.iter().any(|tip| unique.contains(tip.as_str())), "Base no longer contains an inherited fast-forward");

    // A worker commit remains unpublished when local main follows it. Unlogged
    // candidates (including side parents of a merge) need independent evidence.
    let unexplained: HashSet<_> = work.iter().copied().filter(|sha| !movements.own.contains(*sha)).collect();
    if !unexplained.is_empty() {
        if unique.len() == work.len() {
            let mut missing = unexplained;
            for (topic, tip) in &movements.topics {
                if missing.is_empty() {
                    break;
                }
                let confirmed = topic_commits(wt, topic, tip)?;
                missing.retain(|sha| !confirmed.contains(*sha));
            }
            ensure!(missing.is_empty(), "Unattributed topic history");
        } else {
            ensure!(movements.topics.is_empty() && !movements.base_tips.is_empty(), "Ambiguous local history");
            let mut remaining = args.clone();
            remaining.extend(movements.base_tips.iter().map(String::as_str));
            let remaining = git(wt, &remaining)?;
            ensure!(!remaining.lines().any(|sha| unexplained.contains(sha)), "Unattributed local history");
            work.retain(|sha| !unexplained.contains(*sha));
        }
    }
    Ok(work.len() as i64)
}

#[derive(Default)]
struct Movements {
    own: HashSet<String>,
    base_tips: Vec<String>,
    topics: Vec<(String, String)>,
}

fn created_commit(action: &str) -> bool {
    action.starts_with("commit:") || action.starts_with("commit (") || action.starts_with("cherry-pick:") ||
        (action.starts_with("merge ") && action.contains("Merge made by"))
}

/// Confirm individual commits made on the topic. A checkout, reset or fast-forward
/// can put any amount of inherited history behind a matching tip.
fn topic_commits(wt: &Path, topic: &str, tip: &str) -> Result<HashSet<String>> {
    let reference = format!("refs/heads/{topic}");
    git(wt, &["check-ref-format", &reference])?;
    let log = git(wt, &["reflog", "show", "--format=%H %gs", &reference])?;
    ensure!(log.split_whitespace().next() == Some(tip), "Unconfirmed fast-forward source");
    let mut commits = HashSet::new();
    for line in log.lines() {
        let (sha, action) = line.split_once(' ').context("Missing topic reflog action")?;
        if !created_commit(action) {
            break;
        }
        commits.insert(sha.to_owned());
    }
    Ok(commits)
}

fn recorded_commits(wt: &Path, branch: &str, base: &str, start: &str, head: &str, candidates: &HashSet<&str>) -> Result<Movements> {
    let mut movements = Movements::default();
    let remote = format!("origin/{base}");
    let log = git(wt, &["reflog", "show", "--format=%H %gs", &format!("refs/heads/{branch}")])?;
    ensure!(log.split_whitespace().next() == Some(head), "Branch moved or reflog unavailable");
    let mut reached_start = false;
    for line in log.lines() {
        let (sha, action) = line.split_once(' ').unwrap_or((line, ""));
        if sha == start {
            reached_start = true;
            break;
        }
        // Excluded history cannot require a live source branch or its reflog.
        if !candidates.contains(sha) {
            continue;
        }
        if created_commit(action) {
            movements.own.insert(sha.to_owned());
        } else {
            let source = action.strip_prefix("merge ").and_then(|s| s.strip_suffix(": Fast-forward")).context("Ambiguous branch movement")?;
            if source == base || source.strip_prefix("refs/heads/") == Some(base)
                || source == remote || source.strip_prefix("refs/remotes/") == Some(remote.as_str()) {
                movements.base_tips.push(sha.to_owned());
            } else {
                // An object ID, FETCH_HEAD or a rewritten topic is not proof
                // that the imported history came from a separate local branch.
                let topic = source.strip_prefix("refs/heads/").unwrap_or(source);
                movements.topics.push((topic.to_owned(), sha.to_owned()));
            }
        }
    }
    ensure!(reached_start, "Incomplete branch reflog");
    Ok(movements)
}

impl Delivery {
    /// A short phrase for notes and lists, only for work we can establish is outstanding.
    pub fn summary(&self) -> Option<String> {
        let mut parts = vec![];
        if self.uncommitted {
            parts.push("uncommitted changes".to_string());
        }
        if let Some(n) = self.unpushed.filter(|&n| n > 0) {
            let s = if n == 1 { "" } else { "s" };
            parts.push(if self.pushed == Some(false) { format!("{n} commit{s}, no tracked remote branch") } else { format!("{n} commit{s} not pushed") });
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::git::{add_worktree, head_sha, tests::temp_repo};

    fn commit(dir: &Path) {
        git(dir, &["commit", "--allow-empty", "-qm", &super::super::current_branch(dir).unwrap()]).unwrap();
    }

    #[test]
    fn broken_remote_ref_preserves_dirty_state_without_a_publication_claim() {
        let repo = temp_repo();
        let r = repo.path();
        let start = head_sha(r).unwrap();
        git(r, &["checkout", "-qb", "worker"]).unwrap();
        commit(r);
        std::fs::write(r.join("dirty"), "keep").unwrap();
        let dir = r.join(".git/refs/remotes/origin");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["worker", "main"] {
            let path = dir.join(name);
            let blob = git(r, &["rev-parse", "HEAD:a.txt"]).unwrap();
            let tree = git(r, &["rev-parse", "HEAD^{tree}"]).unwrap();
            let missing = format!("{}\n", "1".repeat(start.len()));
            for contents in ["broken\n", "ref: refs/heads/missing\n", &blob, &tree, &missing] {
                std::fs::write(&path, contents).unwrap();
                let d = delivery(r, "worker", "main", Some(&start)).unwrap();
                assert_eq!((d.pushed, d.commits, d.unpushed), (None, None, None));
                assert_eq!(d.summary().as_deref(), Some("uncommitted changes"));
            }
            std::fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn failed_ref_lookup_is_not_confirmed_absence() {
        let repo = temp_repo();
        let r = repo.path();
        let start = head_sha(r).unwrap();
        std::fs::write(r.join("dirty"), "work").unwrap();
        let check = |refs: Result<String>| delivery_with_refs(r, "main", "main", Some(&start), |_| refs).unwrap();
        let prefix = format!(" refs/remotes/origin/main {start} commit\n");
        for failed in [
            Err(anyhow::anyhow!("device offline")),
            Ok(String::new()),
            Ok(prefix.clone()),
            Ok(format!("{prefix}*refs/heads/main {start} commit")),
            Ok(format!("{prefix}*refs/heads/main {} commit\n", "1".repeat(start.len()))),
            Ok(format!("refs/remotes/origin/main truncated\n*refs/heads/main {start} commit\n")),
        ] {
            let d = check(failed);
            assert_eq!((d.pushed, d.commits, d.unpushed), (None, None, None));
            assert_eq!(d.summary().as_deref(), Some("uncommitted changes"));
            assert_eq!(serde_json::to_value(&d).unwrap().get("pushed"), Some(&serde_json::Value::Null));
        }
        assert_eq!(check(Ok(format!("*refs/heads/main {start} commit\n"))).pushed, Some(false));
        assert_eq!(check(Ok(format!("{prefix}*refs/heads/main {start} commit\n"))).pushed, Some(true));
    }

    #[test]
    fn portable_listing_counts_work_without_root_refs_or_exists() {
        let repo = temp_repo();
        let r = repo.path();
        let start = head_sha(r).unwrap();
        git(r, &["checkout", "-qb", "worker"]).unwrap();
        commit(r);
        let check = || delivery_with_refs(r, "worker", "main", Some(&start), |args| {
            assert!(!args.contains(&"--include-root-refs"));
            assert!(args.contains(&"--sort=HEAD"));
            git(r, args)
        }).unwrap();
        for args in crate::devices::missing_ref_probes("refs/remotes/origin/worker") {
            assert!(!args.contains(&"--exists"));
        }
        let d = check();
        assert_eq!((d.pushed, d.commits, d.unpushed), (Some(false), Some(1), Some(1)));
        assert!(d.summary().is_some());
        git(r, &["update-ref", "refs/remotes/origin/worker", "HEAD"]).unwrap();
        let d = check();
        assert_eq!((d.pushed, d.commits, d.unpushed), (Some(true), Some(1), Some(0)));
        assert!(d.summary().is_none());
    }

    #[test]
    fn stale_main_publication_and_merges() {
        let repo = temp_repo();
        let r = repo.path();
        let remote = r.join("origin.git");
        git(r, &["init", "--bare", "-q", remote.to_str().unwrap()]).unwrap();
        git(r, &["remote", "add", "origin", remote.to_str().unwrap()]).unwrap();
        let upstream = r.join("upstream");
        add_worktree(r, &upstream, "upstream", "main").unwrap();
        let publish = || git(&upstream, &["push", "-q", "origin", "HEAD:main"]).unwrap();
        for _ in 0..10 {
            commit(&upstream);
        }
        publish();
        let w = r.join("worker");
        add_worktree(r, &w, "worker", "origin/main").unwrap();
        let start = head_sha(&w).unwrap();
        let check = || delivery(&w, "worker", "main", Some(&start)).unwrap();
        assert_eq!(check().commits, Some(0));
        assert_eq!(check().summary(), None);
        commit(&w);
        git(&w, &["push", "-q", "origin", "worker"]).unwrap();
        commit(&w);
        commit(&w);
        assert_eq!(git(&w, &["rev-list", "--count", "main..HEAD"]).unwrap().trim(), "13");
        let d = check();
        assert_eq!((d.commits, d.unpushed), (Some(3), Some(2)));
        assert_eq!(d.summary().as_deref(), Some("2 commits not pushed"));

        // Two upstream commits and the worker's merge commit. Only the merge is new work.
        commit(&upstream);
        commit(&upstream);
        publish();
        git(&w, &["merge", "-q", "--no-edit", "origin/main"]).unwrap();
        let d = check();
        assert_eq!((d.commits, d.unpushed), (Some(4), Some(3)));
        git(&w, &["push", "-q", "origin", "worker"]).unwrap();
        assert_eq!(check().summary(), None);
        git(&upstream, &["merge", "--ff-only", "worker"]).unwrap();
        publish();
        let d = check();
        assert_eq!((d.commits, d.unpushed, d.summary()), (Some(0), Some(0), None));
    }

    #[test]
    fn custom_start_and_base_are_independent_exclusions() {
        let repo = temp_repo();
        let r = repo.path();
        let w = r.join("worker");
        add_worktree(r, &w, "worker", "main").unwrap();
        commit(&w);
        let start = head_sha(&w).unwrap();
        for _ in 0..3 {
            commit(&w);
        }
        let check = || delivery(&w, "worker", "main", Some(&start)).unwrap();
        assert_eq!(check().unpushed, Some(3));
        commit(r);
        git(&w, &["merge", "-q", "--no-edit", "main"]).unwrap();
        assert_eq!(check().commits, None);
        git(r, &["update-ref", "refs/remotes/origin/main", "HEAD"]).unwrap();
        let d = check();
        assert_eq!((d.commits, d.unpushed), (Some(4), Some(4)));
    }

    #[test]
    fn local_fast_forward_with_missing_or_stale_origin() {
        for stale in [false, true] {
            let repo = temp_repo();
            let r = repo.path();
            let w = r.join("worker");
            add_worktree(r, &w, "worker", "main").unwrap();
            let start = head_sha(&w).unwrap();
            if stale {
                git(r, &["update-ref", "refs/remotes/origin/main", &start]).unwrap();
            }
            let check = || delivery(&w, "worker", "main", Some(&start)).unwrap();
            commit(r);
            commit(r);
            git(&w, &["merge", "--ff-only", "main"]).unwrap();
            let d = check();
            assert_eq!((d.commits, d.unpushed, d.summary()), (Some(0), Some(0), None));
            commit(&w);
            assert_eq!(check().unpushed, Some(1));
            // Reverse the direction. Advancing only local main is not publication.
            git(r, &["merge", "--ff-only", "worker"]).unwrap();
            assert_eq!(check().unpushed, Some(1));
            git(r, &["update-ref", "refs/remotes/origin/worker", "worker"]).unwrap();
            assert_eq!(check().unpushed, Some(0));
            commit(&w);
            let d = check();
            assert_eq!((d.commits, d.unpushed), (Some(2), Some(1)));
            git(r, &["reflog", "expire", "--expire=all", "refs/heads/worker"]).unwrap();
            assert_eq!(check().commits, None);
        }
    }

    #[test]
    fn rewritten_base_cannot_turn_an_inherited_fast_forward_into_worker_work() {
        let repo = temp_repo();
        let r = repo.path();
        let start = head_sha(r).unwrap();
        git(r, &["update-ref", "refs/remotes/origin/main", &start]).unwrap();
        let w = r.join("worker");
        add_worktree(r, &w, "worker", "main").unwrap();
        let check = || delivery(&w, "worker", "main", Some(&start)).unwrap();
        commit(r);
        let partial = head_sha(r).unwrap();
        commit(r);
        let inherited = head_sha(r).unwrap();
        git(&w, &["merge", "--ff-only", "main"]).unwrap();
        assert_eq!(check().unpushed, Some(0));

        // Move the fixture ref without changing any files in the worktree.
        git(r, &["update-ref", "refs/heads/main", &start, &inherited]).unwrap();
        let d = check();
        assert_eq!((d.commits, d.unpushed, d.summary()), (None, None, None));
        commit(&w);
        git(r, &["update-ref", "refs/heads/main", &partial, &start]).unwrap();
        let d = check();
        assert_eq!((d.commits, d.unpushed, d.summary()), (None, None, None));
        git(r, &["update-ref", "refs/remotes/origin/main", &inherited]).unwrap();
        let d = check();
        assert_eq!((d.commits, d.unpushed), (Some(1), Some(1)));
    }

    #[test]
    fn anonymous_fast_forward_after_base_rewrite_is_unknown() {
        let repo = temp_repo();
        let r = repo.path();
        let start = head_sha(r).unwrap();
        let w = r.join("worker");
        add_worktree(r, &w, "worker", "main").unwrap();
        git(r, &["update-ref", "refs/remotes/origin/main", &start]).unwrap();
        commit(r);
        let inherited = head_sha(r).unwrap();
        git(&w, &["merge", "--ff-only", &inherited]).unwrap();
        git(r, &["update-ref", "refs/heads/main", &start, &inherited]).unwrap();
        let d = delivery(&w, "worker", "main", Some(&start)).unwrap();
        assert_eq!((d.commits, d.unpushed, d.summary()), (None, None, None));
    }

    #[test]
    fn topic_tip_does_not_prove_inherited_main_commits_after_rewrite() {
        for created_on_new_main in [false, true] {
            let repo = temp_repo();
            let r = repo.path();
            let start = head_sha(r).unwrap();
            git(r, &["update-ref", "refs/remotes/origin/main", &start]).unwrap();
            let worker = r.join("worker");
            let topic = r.join("topic");
            add_worktree(r, &worker, "worker", "main").unwrap();
            if !created_on_new_main {
                add_worktree(r, &topic, "topic", "main").unwrap();
            }
            commit(r);
            commit(r);
            let inherited = head_sha(r).unwrap();
            if created_on_new_main {
                add_worktree(r, &topic, "topic", "main").unwrap();
            } else {
                git(&topic, &["merge", "--ff-only", "main"]).unwrap();
            }
            commit(&topic);
            git(&worker, &["merge", "--ff-only", "topic"]).unwrap();
            git(r, &["update-ref", "refs/heads/main", &start, &inherited]).unwrap();
            let check = || delivery(&worker, "worker", "main", Some(&start)).unwrap();
            let d = check();
            assert_eq!((d.commits, d.unpushed, d.summary()), (None, None, None));
            // Once the inherited commits are independently excluded, only
            // the one commit made directly on topic is attributable.
            git(r, &["update-ref", "refs/remotes/origin/main", &inherited]).unwrap();
            let d = check();
            assert_eq!((d.commits, d.unpushed), (Some(1), Some(1)));
            git(r, &["reflog", "expire", "--expire=all", "refs/heads/topic"]).unwrap();
            assert_eq!(check().commits, None);
        }
    }

    #[test]
    fn unpublished_topic_then_local_base_fast_forward_is_ambiguous() {
        let repo = temp_repo();
        let r = repo.path();
        let start = head_sha(r).unwrap();
        git(r, &["update-ref", "refs/remotes/origin/main", &start]).unwrap();
        let worker = r.join("worker");
        let topic = r.join("topic");
        add_worktree(r, &worker, "worker", "main").unwrap();
        add_worktree(r, &topic, "topic", "main").unwrap();
        commit(&topic);
        commit(&topic);
        git(&worker, &["merge", "--ff-only", "topic"]).unwrap();
        let check = || delivery(&worker, "worker", "main", Some(&start)).unwrap();
        assert_eq!(check().unpushed, Some(2));
        git(r, &["merge", "--ff-only", "worker"]).unwrap();
        let d = check();
        assert_eq!((d.commits, d.unpushed, d.summary()), (None, None, None));
        git(r, &["update-ref", "refs/remotes/origin/main", "main"]).unwrap();
        assert_eq!(check().unpushed, Some(0));
    }

    #[test]
    fn untracked_files_warn_even_when_git_hides_them_and_history_is_unknown() {
        let repo = temp_repo();
        let r = repo.path();
        let w = r.join("worker");
        add_worktree(r, &w, "worker", "main").unwrap();
        let start = head_sha(&w).unwrap();
        git(&w, &["config", "status.showUntrackedFiles", "no"]).unwrap();
        std::fs::write(w.join("new.txt"), "new work").unwrap();
        assert!(git(&w, &["status", "--porcelain"]).unwrap().is_empty());
        assert!(super::super::is_dirty(&w).unwrap());
        for pin in [None, Some(start.as_str())] {
            let d = delivery(&w, "worker", "main", pin).unwrap();
            assert_eq!(d.commits, pin.map(|_| 0));
            assert_eq!(d.summary().as_deref(), Some("uncommitted changes"));
        }
    }

    #[test]
    fn changed_or_detached_branch_preserves_dirty_warnings() {
        let repo = temp_repo();
        let r = repo.path();
        let w = r.join("worker");
        add_worktree(r, &w, "worker", "main").unwrap();
        let start = head_sha(&w).unwrap();
        git(&w, &["checkout", "-qb", "other"]).unwrap();
        commit(&w);
        let check = || delivery(&w, "worker", "main", Some(&start)).unwrap();
        let clean = check();
        assert_eq!((clean.commits, clean.unpushed, clean.summary()), (None, None, None));
        std::fs::write(w.join("a.txt"), "modified").unwrap();
        let d = check();
        assert!(d.uncommitted);
        assert_eq!((d.commits, d.unpushed), (None, None));
        assert_eq!(d.summary().as_deref(), Some("uncommitted changes"));
        git(&w, &["checkout", "-q", "--detach"]).unwrap();
        let detached = check();
        assert_eq!((detached.commits, detached.unpushed), (None, None));
        assert_eq!(detached.summary().as_deref(), Some("uncommitted changes"));
    }

    #[test]
    fn uncertain_history_never_generates_commit_alerts() {
        let repo = temp_repo();
        let r = repo.path();
        let w = r.join("worker");
        add_worktree(r, &w, "worker", "main").unwrap();
        commit(&w);
        commit(r);
        let unrelated = head_sha(r).unwrap();
        for start in [None, Some("main"), Some("0000000000000000000000000000000000000000"), Some(unrelated.as_str())] {
            let d = delivery(&w, "worker", "main", start).unwrap();
            assert_eq!((d.commits, d.unpushed, d.summary()), (None, None, None));
        }
        std::fs::write(w.join("dirty"), "change").unwrap();
        let d = delivery(&w, "worker", "main", None).unwrap();
        assert_eq!(d.summary().as_deref(), Some("uncommitted changes"));
        assert!(delivery(&r.join("missing"), "worker", "main", None).is_err());
    }
}
