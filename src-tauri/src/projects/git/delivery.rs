//! Offline delivery accounting. Use the same target and snapshot for both counts.
use super::{git, valid_sha};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Delivery {
    pub uncommitted: bool,
    /// Unknown for legacy workers or incomplete ancestry. Never infer zero from a Git error.
    pub commits: Option<i64>,
    pub unpushed: Option<i64>,
    /// A tracking ref exists for the worker branch in this checkout.
    pub pushed: bool,
}

pub fn delivery(wt: &Path, branch: &str, base: &str, start: Option<&str>) -> Result<Delivery> {
    let status = git(wt, &["status", "--porcelain=v2", "--branch", "--no-ahead-behind"])?;
    let field = |prefix: &str| status.lines().find_map(|s| s.strip_prefix(prefix));
    ensure!(field("# branch.head ") == Some(branch), "Worker branch changed");
    let head = field("# branch.oid ").filter(|s| valid_sha(s)).context("Missing worker HEAD")?;
    let uncommitted = status.lines().any(|s| !s.starts_with("# "));

    // One successful enumeration distinguishes absent refs from an unreachable device.
    let upstream = format!("refs/remotes/origin/{base}");
    let published = format!("refs/remotes/origin/{branch}");
    let refs = git(wt, &["for-each-ref", "--format=%(refname) %(objectname)", &upstream, &published])?;
    let lookup = |name: &str| refs.lines().filter_map(|s| s.split_once(' ')).find(|(r, _)| *r == name).map(|(_, sha)| sha);
    let pushed = lookup(&published);
    let counts = start.filter(|s| valid_sha(s)).and_then(|sha| counts(wt, head, sha, lookup(&upstream), pushed).ok());
    Ok(Delivery {
        uncommitted,
        commits: counts.map(|c| c.0),
        unpushed: counts.map(|c| c.1),
        pushed: pushed.is_some(),
    })
}

fn counts(wt: &Path, head: &str, start: &str, upstream: Option<&str>, published: Option<&str>) -> Result<(i64, i64)> {
    if head == start {
        return Ok((0, 0));
    }
    ensure!(git(wt, &["rev-parse", "--is-shallow-repository"])?.trim() == "false", "Incomplete history");
    // A rewritten or unrelated branch cannot safely be attributed to this worker.
    git(wt, &["merge-base", "--is-ancestor", start, head])?;
    if upstream.is_none() {
        // Without the base tracking ref we cannot identify history brought in by a merge.
        let merges = git(wt, &["rev-list", "--merges", "-1", head, "--not", start])?;
        ensure!(merges.trim().is_empty(), "Missing base ancestry");
    }
    // Subtract the union, even when the base has diverged or been merged into the worker.
    let mut args = vec!["rev-list", "--count", head, "--not", start];
    args.extend(upstream);
    let commits = git(wt, &args)?.trim().parse()?;
    let unpushed = match published {
        Some(sha) if commits > 0 => {
            args.push(sha);
            git(wt, &args)?.trim().parse()?
        }
        _ => commits,
    };
    Ok((commits, unpushed))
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
            parts.push(if self.pushed { format!("{n} commit{s} not pushed") } else { format!("{n} commit{s}, no tracked remote branch") });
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
        assert!(delivery(&w, "other", "main", None).is_err());
        assert!(delivery(&r.join("missing"), "worker", "main", None).is_err());
    }
}
