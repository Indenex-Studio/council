//! Native enrollment only. GitHub may retain it across pushes by writers.
//! expectedHeadOid guards submission, not the eventual merge.
use anyhow::{ensure, Context, Result};
use serde_json::Value;

const QUERY: &str = r#"query($owner:String!, $name:String!, $number:Int!) {
 repository(owner:$owner,name:$name) {
  autoMergeAllowed squashMergeAllowed viewerPermission
  pullRequest(number:$number) {
   id url state isDraft isCrossRepository headRefName baseRefName headRefOid
   headRepository { nameWithOwner } baseRepository { nameWithOwner }
   headRef { target { oid } }
   autoMergeRequest { enabledAt }
   mergeable mergeStateStatus reviewDecision viewerCanEnableAutoMerge
   viewerCanMergeAsAdmin isMergeQueueEnabled
   baseRef { branchProtectionRule {
    isAdminEnforced allowsForcePushes requiresApprovingReviews requiredApprovingReviewCount
    dismissesStaleReviews requireLastPushApproval requiresStatusChecks
    requiresStrictStatusChecks requiredStatusCheckContexts
    bypassForcePushAllowances(first:1) { totalCount }
    bypassPullRequestAllowances(first:1) { totalCount }
   } }
  }
 }
}"#;
const ENABLE: &str = r#"mutation($id:ID!, $sha:GitObjectID!) {
 enablePullRequestAutoMerge(input:{pullRequestId:$id, expectedHeadOid:$sha, mergeMethod:SQUASH}) {
  pullRequest { id url state isDraft isCrossRepository headRefName baseRefName headRefOid
   headRepository { nameWithOwner } baseRepository { nameWithOwner }
   headRef { target { oid } } autoMergeRequest { enabledAt } }
 }
}"#;

pub(crate) struct Target<'a> {
    pub repo: &'a str,
    pub url: &'a str,
    pub branch: &'a str,
    pub base: &'a str,
    pub sha: &'a str,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Status {
    Pending,
    Enrolled,
    EnrolledChanged,
    Closed,
}

impl Target<'_> {
    fn verify(&self, pr: &Value) -> Result<()> {
        ensure!(
            pr["url"] == self.url
                && pr["state"] == "OPEN"
                && pr["isCrossRepository"] == false
                && pr["headRepository"]["nameWithOwner"] == self.repo
                && pr["baseRepository"]["nameWithOwner"] == self.repo
                && pr["headRefName"] == self.branch
                && pr["baseRefName"] == self.base
                && pr["headRefOid"] == self.sha
                && pr["headRef"]["target"]["oid"] == self.sha,
            "PR destination, branch or reviewed head changed. Inspect GitHub before proceeding."
        );
        Ok(())
    }
}

fn protections(repo: &Value, pr: &Value) -> Result<()> {
    ensure!(
        repo["autoMergeAllowed"] == true && repo["squashMergeAllowed"] == true,
        "GitHub must allow auto-merge and squash merges"
    );
    ensure!(
        matches!(
            repo["viewerPermission"].as_str(),
            Some("WRITE" | "MAINTAIN" | "ADMIN")
        ) && pr["viewerCanEnableAutoMerge"] == true
            && pr["viewerCanMergeAsAdmin"] == false
            && pr["isMergeQueueEnabled"] == false,
        "Native enrollment unavailable, admin override or merge queue detected"
    );
    // MERGEABLE only rules out conflicts. Require a separate, positive
    // review blocker even if checks are also running.
    ensure!(
        pr["mergeable"] == "MERGEABLE"
            && pr["mergeStateStatus"] == "BLOCKED"
            && pr["reviewDecision"] == "REVIEW_REQUIRED",
        "Requires a conflict-free PR still blocked on required review. Immediately mergeable or uncertain states are excluded."
    );
    let rule = &pr["baseRef"]["branchProtectionRule"];
    ensure!(
        rule["isAdminEnforced"] == true
            && rule["allowsForcePushes"] == false
            && rule["bypassForcePushAllowances"]["totalCount"] == 0
            && rule["bypassPullRequestAllowances"]["totalCount"] == 0,
        "Cannot verify enforced base protection without bypasses or force pushes"
    );
    ensure!(
        rule["requiresApprovingReviews"] == true
            && rule["requiredApprovingReviewCount"].as_u64().unwrap_or(0) > 0
            && rule["dismissesStaleReviews"] == true
            && rule["requireLastPushApproval"] == true,
        "Base must dismiss stale approvals and require approval of the last push"
    );
    ensure!(
        rule["requiresStatusChecks"] == true
            && rule["requiresStrictStatusChecks"] == true
            && rule["requiredStatusCheckContexts"]
                .as_array()
                .is_some_and(|a| !a.is_empty()
                    && a.iter()
                        .all(|x| x.as_str().is_some_and(|s| !s.trim().is_empty()))),
        "Base must require named status checks and an up-to-date branch"
    );
    Ok(())
}

fn enrolled(pr: &Value) -> Result<bool> {
    let request = pr
        .get("autoMergeRequest")
        .context("Missing GitHub auto-merge state")?;
    if request.is_null() {
        return Ok(false);
    }
    ensure!(
        request["enabledAt"].as_str().is_some_and(|s| !s.is_empty()),
        "Unconfirmed GitHub enrollment"
    );
    Ok(true)
}

async fn run<F: std::future::Future<Output = Result<String>>>(
    t: &Target<'_>,
    mut send: impl FnMut(Vec<String>) -> F,
    claim: impl FnOnce() -> Result<()>,
) -> Result<Status> {
    let (owner, name) = t.repo.split_once('/').context("Invalid repository")?;
    let number = t
        .url
        .rsplit('/')
        .next()
        .context("Missing PR number")?
        .parse::<i32>()?;
    let query = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={QUERY}"),
        "-f".into(),
        format!("owner={owner}"),
        "-f".into(),
        format!("name={name}"),
        "-F".into(),
        format!("number={number}"),
    ];
    let data: Value = serde_json::from_str(
        &send(query)
            .await
            .context("Cannot verify GitHub permissions and branch protection")?,
    )?;
    ensure!(
        data.get("errors").is_none(),
        "GitHub could not verify protection and enrollment"
    );
    let repo = &data["data"]["repository"];
    let pr = &repo["pullRequest"];
    ensure!(pr["url"] == t.url, "Unexpected GitHub pull request");
    if matches!(pr["state"].as_str(), Some("CLOSED" | "MERGED")) {
        return Ok(Status::Closed);
    }
    ensure!(pr["state"] == "OPEN", "Unknown pull request state");
    if enrolled(pr)? {
        return Ok(if t.verify(pr).is_ok() {
            Status::Enrolled
        } else {
            Status::EnrolledChanged
        });
    }
    t.verify(pr)?;
    if pr["isDraft"] == true {
        return Ok(Status::Pending);
    }
    ensure!(pr["isDraft"] == false, "Unknown draft state");
    protections(repo, pr)?;
    let id = pr["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Missing PR ID")?;
    let mutation = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={ENABLE}"),
        "-f".into(),
        format!("id={id}"),
        "-f".into(),
        format!("sha={}", t.sha),
    ];
    claim()?;
    let result: Value = serde_json::from_str(
        &send(mutation)
            .await
            .context("Enrollment unconfirmed. Check GitHub.")?,
    )?;
    let after = &result["data"]["enablePullRequestAutoMerge"]["pullRequest"];
    ensure!(
        result.get("errors").is_none()
            && after["id"] == id
            && after["isDraft"] == false
            && enrolled(after)?,
        "GitHub did not confirm enrollment. Inspect the PR."
    );
    // A positive receipt means GitHub may still merge even if the target
    // changed in flight. Never present a confirmed request as blocked.
    Ok(if t.verify(after).is_ok() {
        Status::Enrolled
    } else {
        Status::EnrolledChanged
    })
}

pub(crate) async fn check(
    st: &crate::state::AppState,
    t: &Target<'_>,
    claim: impl FnOnce() -> Result<()>,
) -> Result<Status> {
    super::enabled(st)?;
    super::check_pr_url(t.repo, t.url)?;
    crate::projects::verify_review_sha(Some(t.sha), t.sha)?;
    run(
        t,
        |args| async move { super::run_gh(st, &args).await },
        claim,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::future::ready;

    const T: Target = Target {
        repo: "org/demo",
        url: "https://github.com/org/demo/pull/7",
        branch: "worker",
        base: "main",
        sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    };
    fn fixture() -> Value {
        json!({"data":{"repository":{"autoMergeAllowed":true,"squashMergeAllowed":true,"viewerPermission":"WRITE",
 "pullRequest":{"id":"PR_7","url":T.url,"state":"OPEN","isDraft":false,"isCrossRepository":false,
 "headRepository":{"nameWithOwner":T.repo},"baseRepository":{"nameWithOwner":T.repo},
 "headRefName":T.branch,"baseRefName":T.base,"headRefOid":T.sha,"headRef":{"target":{"oid":T.sha}},
 "autoMergeRequest":null,"mergeable":"MERGEABLE","mergeStateStatus":"BLOCKED","reviewDecision":"REVIEW_REQUIRED",
 "viewerCanEnableAutoMerge":true,"viewerCanMergeAsAdmin":false,"isMergeQueueEnabled":false,
 "baseRef":{"branchProtectionRule":{"isAdminEnforced":true,"allowsForcePushes":false,"requiresApprovingReviews":true,
 "requiredApprovingReviewCount":1,"dismissesStaleReviews":true,"requireLastPushApproval":true,
 "requiresStatusChecks":true,"requiresStrictStatusChecks":true,"requiredStatusCheckContexts":["ci"],
 "bypassForcePushAllowances":{"totalCount":0},"bypassPullRequestAllowances":{"totalCount":0}}}}}}})
    }
    async fn read_only(data: Value) -> Result<Status> {
        run(
            &T,
            |args| {
                assert!(args[3].starts_with("query=query"));
                ready(Ok(data.to_string()))
            },
            || panic!("unexpected enrollment"),
        )
        .await
    }
    #[tokio::test]
    async fn drafts_and_existing_requests_are_read_only() {
        let mut data = fixture();
        data["data"]["repository"]["pullRequest"]["isDraft"] = json!(true);
        assert_eq!(read_only(data.clone()).await.unwrap(), Status::Pending);
        let pr = &mut data["data"]["repository"]["pullRequest"];
        pr["isDraft"] = json!(false);
        pr["autoMergeRequest"] = json!({"enabledAt":"2026-01-01T00:00:00Z"});
        assert_eq!(read_only(data.clone()).await.unwrap(), Status::Enrolled);
        data["data"]["repository"]["pullRequest"]["headRefOid"] = json!("later");
        assert_eq!(
            read_only(data.clone()).await.unwrap(),
            Status::EnrolledChanged
        );
        data["data"]["repository"]["pullRequest"]["state"] = json!("CLOSED");
        assert_eq!(read_only(data).await.unwrap(), Status::Closed);
    }
    #[tokio::test]
    async fn unsafe_or_incomplete_evidence_never_writes() {
        for (path, value) in [
            ("headRefOid", json!("moved")),
            ("headRef/target/oid", json!("other")),
            ("baseRefName", json!("dev")),
            ("headRefName", json!("foreign")),
            ("headRepository/nameWithOwner", json!("fork/demo")),
            ("url", json!("other")),
            ("state", json!("UNKNOWN")),
            ("isCrossRepository", json!(true)),
            ("mergeStateStatus", json!("CLEAN")),
            ("mergeStateStatus", json!("UNSTABLE")),
            ("mergeable", json!("CONFLICTING")),
            ("isDraft", Value::Null),
            ("autoMergeRequest", json!({})),
            (
                "baseRef/branchProtectionRule/allowsForcePushes",
                json!(true),
            ),
            ("mergeStateStatus", json!("UNKNOWN")),
            ("reviewDecision", json!("APPROVED")),
            ("viewerCanEnableAutoMerge", json!(false)),
            ("isMergeQueueEnabled", json!(true)),
            ("viewerCanMergeAsAdmin", json!(true)),
            ("baseRef/branchProtectionRule", Value::Null),
            (
                "baseRef/branchProtectionRule/requiredStatusCheckContexts",
                json!([]),
            ),
            (
                "baseRef/branchProtectionRule/bypassPullRequestAllowances/totalCount",
                json!(1),
            ),
        ] {
            let mut data = fixture();
            *data
                .pointer_mut(&format!("/data/repository/pullRequest/{path}"))
                .unwrap() = value;
            assert!(read_only(data).await.is_err(), "{path}");
        }
        for field in [
            "dismissesStaleReviews",
            "requireLastPushApproval",
            "isAdminEnforced",
            "requiresStrictStatusChecks",
            "requiresStatusChecks",
            "requiresApprovingReviews",
            "requiredApprovingReviewCount",
        ] {
            let mut data = fixture();
            data["data"]["repository"]["pullRequest"]["baseRef"]["branchProtectionRule"][field] =
                json!(false);
            assert!(read_only(data).await.is_err(), "{field}");
        }
        let mut data = fixture();
        data["errors"] = json!([{"message":"partial response"}]);
        assert!(read_only(data).await.is_err());
        let mut data = fixture();
        data["data"]["repository"]["autoMergeAllowed"] = json!(false);
        assert!(read_only(data).await.is_err());
    }
    #[tokio::test]
    async fn force_push_exceptions_must_be_verifiably_empty() {
        assert!(QUERY.contains("bypassForcePushAllowances(first:1) { totalCount }"));
        for exceptions in [
            json!({"totalCount":1}),
            json!({}),
            Value::Null,
            json!({"totalCount":"0"}),
        ] {
            let mut data = fixture();
            let rule =
                &mut data["data"]["repository"]["pullRequest"]["baseRef"]["branchProtectionRule"];
            assert_eq!(rule["allowsForcePushes"], false);
            rule["bypassForcePushAllowances"] = exceptions;
            assert!(read_only(data).await.is_err());
        }
    }

    #[tokio::test]
    async fn binds_exact_sha_and_requires_positive_receipt() {
        for mode in ["ok", "race", "missing", "errors", "moved", "timeout"] {
            let data = fixture();
            let mut pr = data["data"]["repository"]["pullRequest"].clone();
            if mode != "missing" {
                pr["autoMergeRequest"] = json!({"enabledAt":"2026-01-01T00:00:00Z"});
            }
            if mode == "moved" {
                pr["headRefOid"] = json!("other");
            }
            let mut receipt = json!({"data":{"enablePullRequestAutoMerge":{"pullRequest":pr}}});
            if mode == "errors" {
                receipt["errors"] = json!([{}]);
            }
            let mut calls = 0;
            let result = run(
                &T,
                |args| {
                    calls += 1;
                    if calls == 1 {
                        return ready(Ok(data.to_string()));
                    }
                    assert_eq!(calls, 2);
                    assert_eq!(&args[..3], ["api", "graphql", "-f"]);
                    assert!(
                        args[3].contains("enablePullRequestAutoMerge")
                            && args[3].contains("expectedHeadOid:$sha")
                    );
                    assert_eq!(args[5], "id=PR_7");
                    assert_eq!(args[7], format!("sha={}", T.sha));
                    if mode == "timeout" {
                        return ready(Err(anyhow::anyhow!("timeout")));
                    }
                    ready(Ok(receipt.to_string()))
                },
                || {
                    ensure!(mode != "race", "approval revoked");
                    Ok(())
                },
            )
            .await;
            match mode {
                "ok" => assert_eq!(result.unwrap(), Status::Enrolled),
                "moved" => assert_eq!(result.unwrap(), Status::EnrolledChanged),
                _ => assert!(result.is_err(), "{mode}"),
            }
            assert_eq!(calls, if mode == "race" { 1 } else { 2 });
        }
    }
}
