//! Publication inputs must come from one approved snapshot. No branch-name refspecs.
use anyhow::{ensure, Result};

/// The reviewer must supply the snapshot inspected before starting the review.
pub fn verify_review(expected: Option<&str>, current: &str) -> Result<()> {
    ensure!(
        current.len() == 40 && current.bytes().all(|b| b.is_ascii_hexdigit()) && expected == Some(current),
        "The expected_sha must be the full commit reviewed and still match the worker branch. Review again."
    );
    Ok(())
}

/// Bind the owner's confirmation to the exact decisions, even if another
/// reviewer subsequently passes the very same commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub commit: String,
    review: String,
    signoff: Option<String>,
}

impl std::fmt::Display for Approval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.commit)
    }
}

pub struct Decision<'a> {
    pub id: &'a str,
    pub text: &'a str,
    pub status: Option<&'a str>,
    pub data: Option<&'a serde_json::Value>,
}

impl Approval {
    /// Both decisions must be the latest entries in one consistent timeline read.
    pub fn capture(
        branch: &str,
        commit: &str,
        review: Option<Decision<'_>>,
        visual: bool,
        signoff: Option<Decision<'_>>,
    ) -> Result<Self> {
        use anyhow::Context;
        let review = review.context("No review yet: start a read-only reviewer on this branch")?;
        let d = review.data.context("Missing review data")?;
        ensure!(
            review.status == Some("passed") && d["passed"] == true,
            "The latest review failed: {}",
            review.text
        );
        ensure!(
            d["branch"] == branch && d["commit"] == commit,
            "The branch has new commits since the review passed. Review again."
        );
        verify_review(d["expected_sha"].as_str(), commit)?;
        let signoff = if visual {
            let decision = signoff.context("The user hasn't signed off the visuals yet")?;
            let d = decision.data.context("Missing visual decision data")?;
            ensure!(
                decision.status == Some("approved") && d["approved"] == true,
                "The user asked for changes to the visuals: {}",
                decision.text
            );
            ensure!(
                d["branch"] == branch && d["commit"] == commit,
                "The branch has new commits since the user signed off the visuals. Ask again."
            );
            Some(decision.id.to_owned())
        } else {
            None
        };
        Ok(Self {
            commit: commit.to_owned(),
            review: review.id.to_owned(),
            signoff,
        })
    }

    pub fn recheck(&self, latest: Result<Self>) -> Result<()> {
        ensure!(
            latest? == *self,
            "Review or visual sign-off changed during publication. Confirm again."
        );
        Ok(())
    }
}

pub fn branch_head(branch: &str, mut git: impl FnMut(&[&str]) -> Result<String>) -> Result<String> {
    ensure!(
        !branch.is_empty()
            && !branch.starts_with('-')
            && branch
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_./".contains(&c)),
        "Invalid worker branch"
    );
    let reference = format!("refs/heads/{branch}");
    git(&["check-ref-format", &reference])?;
    ensure!(
        git(&["symbolic-ref", "--quiet", "HEAD"])?.trim_end() == reference,
        "The worktree is not on the stored worker branch"
    );
    let head = git(&["rev-parse", "--verify", "HEAD^{commit}"])?
        .trim_end()
        .to_owned();
    ensure!(
        head.len() == 40 && head.bytes().all(|b| b.is_ascii_hexdigit()),
        "Expected a full GitHub commit id"
    );
    ensure!(
        git(&["rev-parse", "--verify", &format!("{reference}^{{commit}}")])?.trim_end() == head,
        "The worker branch changed during verification"
    );
    Ok(head)
}

fn destination(repo: &str, raw: &str) -> bool {
    let Some(url) = raw.strip_suffix('\n') else {
        return false;
    };
    [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .any(|prefix| {
        url.strip_prefix(prefix).is_some_and(|name| {
            name.eq_ignore_ascii_case(repo) || name.eq_ignore_ascii_case(&format!("{repo}.git"))
        })
    })
}

#[derive(Debug)]
pub struct Push {
    pub url: String,
    pub refspec: String,
}

pub fn prepare(
    repo: &str,
    branch: &str,
    approved: &str,
    mut git: impl FnMut(&[&str]) -> Result<String>,
) -> Result<Push> {
    ensure!(
        super::repo(repo) && !repo.ends_with(".git"),
        "Invalid GitHub repository"
    );
    // Git expands insteadOf and pushInsteadOf here. Reject multiple destinations, even
    // when the first URL matches. Never include a potentially credentialed URL in errors.
    for args in [
        &["remote", "get-url", "--all", "origin"][..],
        &["remote", "get-url", "--push", "--all", "origin"],
    ] {
        ensure!(
            destination(repo, &git(args)?),
            "The worker origin or push destination differs from the approved GitHub repository"
        );
    }
    ensure!(
        branch_head(branch, git)? == approved,
        "The branch changed after approval"
    );
    Ok(Push {
        url: format!("https://github.com/{repo}.git"),
        refspec: format!("{approved}:refs/heads/{branch}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const SHA: &str = "1234567890123456789012345678901234567890";
    const OTHER: &str = "abcd567890123456789012345678901234567890";
    const URL: &str = "https://github.com/org/game.git\n";
    #[test]
    fn verdict_cannot_follow_a_moving_branch() {
        assert!(verify_review(Some(SHA), SHA).is_ok());
        for expected in [None, Some(""), Some(&SHA[..8]), Some(OTHER)] {
            assert!(verify_review(expected, SHA).is_err());
        }
        for invalid in ["HEAD", &SHA[..8], &"x".repeat(40)] {
            assert!(verify_review(Some(invalid), invalid).is_err());
        }
    }

    #[tokio::test]
    async fn pending_publication_rejects_same_commit_supersession() {
        use serde_json::json;
        let snapshot = |review, passed, signoff, approved, head| {
            let data = json!({"commit":SHA,"expected_sha":SHA,"branch":"topic","passed":passed,"approved":approved});
            Approval::capture(
                "topic",
                head,
                Some(Decision {
                    id: review,
                    text: "review",
                    status: Some(if passed { "passed" } else { "failed" }),
                    data: Some(&data),
                }),
                true,
                Some(Decision {
                    id: signoff,
                    text: "visual",
                    status: Some(if approved { "approved" } else { "changes" }),
                    data: Some(&data),
                }),
            )
        };
        let initial = snapshot("r1", true, "v1", true, SHA).unwrap();
        initial
            .recheck(snapshot("r1", true, "v1", true, SHA))
            .unwrap();
        for latest in [
            snapshot("r2", false, "v1", true, SHA),
            snapshot("r1", true, "v2", false, SHA),
            snapshot("r2", true, "v1", true, SHA),
            snapshot("r1", true, "v2", true, SHA),
            snapshot("r1", true, "v1", true, OTHER),
        ] {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let publish = async { initial.recheck(rx.await.unwrap()) };
            let replace = async {
                tokio::task::yield_now().await;
                tx.send(latest).unwrap();
            };
            let (result, _) = tokio::join!(publish, replace);
            assert!(result.is_err());
        }
    }

    fn plan(fetch: &str, push: &str, symbolic: &str, head: &str, tip: &str) -> Result<Push> {
        prepare("org/game", "topic", SHA, |args| {
            Ok(match args {
                ["remote", "get-url", "--all", "origin"] => fetch,
                ["remote", "get-url", "--push", "--all", "origin"] => push,
                ["check-ref-format", "refs/heads/topic"] => "",
                ["symbolic-ref", "--quiet", "HEAD"] => symbolic,
                ["rev-parse", "--verify", "HEAD^{commit}"] => head,
                ["rev-parse", "--verify", "refs/heads/topic^{commit}"] => tip,
                _ => panic!("{args:?}"),
            }
            .into())
        })
    }
    #[test]
    fn only_one_matching_effective_push_url() {
        for bad in [
            "https://github.com/org/other.git\n",
            "https://github.com.evil/org/game.git\n",
            "https://github.com/org/game.git\nhttps://github.com/org/other.git\n",
            "git@other:org/game.git\n",
            "https://github.com@evil/org/game.git\n",
            "file:///org/game\n",
            "",
        ] {
            assert!(plan(URL, bad, "refs/heads/topic", SHA, SHA).is_err());
            assert!(plan(bad, URL, "refs/heads/topic", SHA, SHA).is_err());
        }
        let p = plan(
            "git@github.com:org/game.git\n",
            URL,
            "refs/heads/topic",
            SHA,
            SHA,
        )
        .unwrap();
        assert_eq!(p.url, "https://github.com/org/game.git");
        assert_eq!(p.refspec, format!("{SHA}:refs/heads/topic"));
    }
    #[test]
    fn reject_switch_detach_and_moved_refs() {
        for (sym, head, tip) in [
            ("refs/heads/main", SHA, SHA),
            ("", SHA, SHA),
            ("refs/heads/topic", SHA, OTHER),
            ("refs/heads/topic", OTHER, OTHER),
        ] {
            assert!(plan(URL, URL, sym, head, tip).is_err());
        }
    }
}
