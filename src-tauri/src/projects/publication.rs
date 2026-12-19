//! Validate the reviewed object independently of mutable branch names.
use super::git;
use anyhow::{ensure, Result};
use std::path::Path;

pub fn require_head(expected: &str, observed: Option<&str>) -> Result<()> {
    ensure!(
        matches!(expected.len(), 40 | 64)
            && expected.bytes().all(|b| b.is_ascii_hexdigit())
            && expected.bytes().any(|b| b != b'0')
            && observed == Some(expected),
        "Missing or changed branch head. Review the current commit again."
    );
    Ok(())
}

/// Same contract as the scoped permissions publication gate.
pub fn verify_review(expected: Option<&str>, current: &str) -> Result<()> {
    ensure!(
        current.len() == 40 && !current.contains(char::is_uppercase) && expected == Some(current),
        "expected_sha must be the full SHA inspected before review. Review again."
    );
    require_head(current, expected)
}

pub fn worker_branch(branch: &str, base: &str) -> Result<()> {
    ensure!(
        !branch.is_empty()
            && branch != base
            && !matches!(branch, "main" | "master" | "production" | "prod")
            && !branch.starts_with('-')
            && !branch.contains("..")
            && !branch.starts_with("refs/")
            && branch
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_/.".contains(&b)),
        "Only a worker branch may be published"
    );
    Ok(())
}

/// Push the object ID itself, so moving the branch after this check cannot
/// substitute another commit. Require the named checkout as well as its tip.
pub fn pinned_refspec(wt: &Path, branch: &str, base: &str, reviewed: &str) -> Result<String> {
    worker_branch(branch, base)?;
    git::valid_branch(wt, branch)?;
    let reference = format!("refs/heads/{branch}");
    ensure!(
        git::git(wt, &["symbolic-ref", "--quiet", "HEAD"])?.trim() == reference,
        "The worker is no longer on the assigned branch"
    );
    for name in ["HEAD", reference.as_str()] {
        let oid = git::git(wt, &["rev-parse", "--verify", name])?;
        require_head(reviewed, Some(oid.trim()))?;
    }
    Ok(format!("{reviewed}:{reference}"))
}

pub fn verify_pr(
    v: &serde_json::Value,
    url: &str,
    branch: &str,
    base: &str,
    reviewed: &str,
    draft: bool,
) -> Result<()> {
    ensure!(
        v["url"] == url
            && v["state"] == "OPEN"
            && (!draft || v["isDraft"] == true)
            && v["isCrossRepository"] == false
            && v["headRefName"] == branch
            && v["baseRefName"] == base,
        "Unexpected pull request target. Inspect the draft before retrying."
    );
    require_head(reviewed, v["headRefOid"].as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn review_requires_original_snapshot() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        assert!(verify_review(Some(&a), &a).is_ok());
        assert!(verify_review(Some(&a), &b).is_err());
        assert!(verify_review(None, &b).is_err());
        for bad in [
            "a".repeat(8),
            "0".repeat(40),
            "A".repeat(40),
            "z".repeat(40),
        ] {
            assert!(verify_review(Some(&bad), &bad).is_err());
        }
    }

    #[test]
    fn divergent_refs_fail_and_push_source_survives_branch_movement() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path();
        let run = |args: &[&str]| git::git(wt, args).unwrap().trim().to_string();
        run(&["init", "-q", "-b", "worker"]);
        let commit = || {
            run(&[
                "-c",
                "user.name=Indenex",
                "-c",
                "user.email=15364122+Indenex@users.noreply.github.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "fixture",
            ])
        };
        commit();
        let approved = run(&["rev-parse", "HEAD"]);
        let pinned = pinned_refspec(wt, "worker", "main", &approved).unwrap();
        run(&["branch", "other"]);
        assert!(pinned_refspec(wt, "other", "main", &approved).is_err());
        commit();
        let moved = run(&["rev-parse", "HEAD"]);
        assert_ne!(approved, moved);
        assert!(pinned_refspec(wt, "worker", "main", &approved).is_err());
        run(&["switch", "-q", "other"]);
        assert_eq!(run(&["rev-parse", "HEAD"]), approved);
        assert!(pinned_refspec(wt, "worker", "main", &approved).is_err());
        assert_eq!(pinned, format!("{approved}:refs/heads/worker"));
        assert!(worker_branch("main", "base").is_err());
        assert!(worker_branch("worker", "worker").is_err());
    }

    #[test]
    fn remote_recheck_and_draft_must_match_reviewed_object() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        require_head(&a, Some(&a)).unwrap();
        assert!(require_head(&a, Some(&b)).is_err());
        assert!(require_head(&a, None).is_err());
        assert!(require_head("HEAD", Some("HEAD")).is_err());
        let mut v = serde_json::json!({"url":"test","state":"OPEN","isDraft":true,"isCrossRepository":false,
            "headRefName":"worker","baseRefName":"main","headRefOid":a});
        let check = |v: &serde_json::Value| verify_pr(v, "test", "worker", "main", &a, true);
        check(&v).unwrap();
        v["headRefOid"] = b.into();
        assert!(check(&v).is_err());
        v["headRefOid"] = a.clone().into();
        v["isDraft"] = false.into();
        assert!(check(&v).is_err());
    }
}
