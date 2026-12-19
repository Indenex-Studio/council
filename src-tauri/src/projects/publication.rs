//! One reviewed publication target across confirmation, push and PR verification.
use super::{git, AppState, Thread};
use crate::github;
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    pub repo: String,
    pub branch: String,
    pub base: String,
    pub sha: String,
    pub worktree: Option<String>,
    pub pr: Option<String>,
}

fn valid_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_branch(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.starts_with("refs/")
        && !s.contains("..")
        && !s.ends_with('.')
        && s.split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
}

fn check_assignment(branch: &str, actual: &str, head: &str) -> Result<String> {
    ensure!(
        valid_branch(branch) && actual == format!("refs/heads/{branch}"),
        "Worker is detached or no longer on its assigned branch"
    );
    ensure!(valid_sha(head), "Cannot determine the exact worker commit");
    Ok(head.to_owned())
}

pub fn assigned_head(wt: &Path, branch: &str) -> Result<String> {
    let actual = git::git(wt, &["symbolic-ref", "--quiet", "HEAD"])
        .context("Worker HEAD is detached or unavailable")?;
    let head = git::git(wt, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    let sha = check_assignment(branch, actual.trim_end(), head.trim_end())?;
    let tip = git::git(
        wt,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
    )?;
    ensure!(
        tip.trim_end() == sha,
        "Assigned branch moved during verification"
    );
    Ok(sha)
}

// A remote can have multiple push URLs, independent of its fetch URL.
// Never include the raw configuration in an error (it may contain credentials).
fn destination(repo: &str, urls: &str) -> Result<String> {
    github::check_repo(repo)?;
    ensure!(
        !repo.split('/').any(|p| matches!(p, "." | "..")),
        "Invalid repository"
    );
    let mut lines = urls.lines();
    let url = lines.next().context("Missing push destination")?;
    ensure!(
        lines.next().is_none(),
        "Multiple push destinations are not allowed"
    );
    let path = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|prefix| url.strip_prefix(prefix))
    .context("Expected a GitHub push destination")?;
    ensure!(
        path.eq_ignore_ascii_case(repo) || path.eq_ignore_ascii_case(&format!("{repo}.git")),
        "Push destination does not match the project GitHub repository"
    );
    Ok(url.to_owned())
}

// Git treats an absolute credential helper as a program, with the operation
// appended after its arguments. Restrict the path to literal shell-safe bytes.
// The helper and redirect policy live only for this one HTTPS push.
fn push_options(endpoint: &str, gh: &Path) -> Result<Vec<String>> {
    if !endpoint.starts_with("https://") {
        return Ok(vec![]);
    }
    let path = gh.to_str().context("Invalid gh path")?;
    ensure!(
        gh.is_absolute()
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._+-".contains(&b)),
        "Expected an absolute gh executable path without spaces or special characters"
    );
    Ok(vec![
        "-c".into(),
        "http.followRedirects=false".into(),
        // URL-specific settings outrank generic command-line config. Match
        // both the reviewed URL and Git HTTP's slash-normalized base.
        "-c".into(),
        format!("http.{endpoint}.followRedirects=false"),
        "-c".into(),
        format!("http.{endpoint}/.followRedirects=false"),
        "-c".into(),
        "credential.helper=".into(),
        "-c".into(),
        "credential.https://github.com.helper=".into(),
        "-c".into(),
        format!("credential.https://github.com.helper={path} auth git-credential"),
    ])
}

// Explicit URL pushes don't update origin/<branch>. Snapshot the exact
// tracking ref before pushing and only advance it after GitHub confirms.
// A split fetch/push origin or custom remapping may track a different repo
// or branch, so reject it before doing anything on the network.
#[derive(Debug, PartialEq)]
struct Tracking {
    reference: String,
    previous: String,
}

impl Target {
    fn tracking(&self, git: &mut impl FnMut(&[&str]) -> Result<String>) -> Result<Tracking> {
        ensure!(
            valid_branch(&self.branch) && self.branch != "HEAD" && self.branch != self.base,
            "Invalid tracking branch"
        );
        let fetch = git(&["remote", "get-url", "--all", "origin"])?;
        destination(&self.repo, &fetch)
            .context("Cannot track publication for a different fetch origin")?;
        let reference = format!("refs/remotes/origin/{}", self.branch);
        let mapping = git(&["config", "--get-all", "remote.origin.fetch"])?;
        let spec = mapping.trim_end().trim_start_matches('+');
        ensure!(
            spec == "refs/heads/*:refs/remotes/origin/*"
                || spec == format!("refs/heads/{}:{reference}", self.branch),
            "Cannot verify origin fetch mapping for the worker branch"
        );
        let refs = git(&[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(symref)",
            &reference,
        ])?;
        let previous = if refs.is_empty() {
            "0".repeat(40)
        } else {
            let fields: Vec<_> = refs.split_whitespace().collect();
            ensure!(
                fields.len() == 2 && fields[0] == reference && valid_sha(fields[1]),
                "Expected a single direct tracking ref"
            );
            fields[1].to_owned()
        };
        Ok(Tracking {
            reference,
            previous,
        })
    }

    fn confirm_tracking(
        &self,
        before: Tracking,
        confirmed: Option<&str>,
        git: &mut impl FnMut(&[&str]) -> Result<String>,
    ) -> Result<()> {
        self.check_remote(confirmed)?;
        let now = self.tracking(git)?;
        if now.previous == self.sha {
            return Ok(());
        }
        ensure!(
            now == before,
            "Published, but tracking changed concurrently. Fetch origin to refresh delivery."
        );
        git(&[
            "update-ref",
            "--no-deref",
            &before.reference,
            &self.sha,
            &before.previous,
        ])
        .context("Published, but tracking update failed. Fetch origin to refresh delivery.")?;
        Ok(())
    }

    pub fn reviewed(st: &AppState, t: &Thread, sha: String, review: &Value) -> Result<Self> {
        let repo = st
            .store
            .project(&t.project_id)?
            .github_repo
            .context("Set the project's GitHub repo first (Project → Settings)")?;
        let branch = t.branch.clone().context("Missing worker branch")?;
        let base = t.base.clone().context("Missing base branch")?;
        let worktree = if t.cloud {
            None
        } else {
            Some(t.worktree_path.clone().context("Missing worktree")?)
        };
        let target = Self {
            repo,
            branch,
            base,
            sha,
            worktree,
            pr: t.pr_url.clone(),
        };
        target.validate(review)?;
        Ok(target)
    }

    fn validate(&self, review: &Value) -> Result<()> {
        github::check_repo(&self.repo)?;
        ensure!(
            valid_branch(&self.branch) && valid_branch(&self.base) && self.branch != self.base,
            "Invalid worker branch or base"
        );
        ensure!(
            valid_sha(&self.sha)
                && review["commit"] == self.sha
                && review["expected_sha"] == self.sha
                && review["branch"] == self.branch
                && review["repo"] == self.repo
                && review["base"] == self.base
                && review["invalidated"] != true,
            "Review does not cover this repository, branch, base and commit. Review again."
        );
        Ok(())
    }

    fn push_args(&self, checked_head: &str, urls: &str) -> Result<Vec<String>> {
        ensure!(
            valid_sha(&self.sha) && checked_head == self.sha,
            "Worker moved after review"
        );
        ensure!(
            valid_branch(&self.branch) && self.branch != self.base,
            "Invalid worker branch"
        );
        let url = destination(&self.repo, urls)?;
        Ok(vec![
            "push".into(),
            "--no-follow-tags".into(),
            "--recurse-submodules=no".into(),
            "--".into(),
            url,
            format!("{}:refs/heads/{}", self.sha, self.branch),
        ])
    }

    async fn push(&self, wt: &Path, gh: &Path) -> Result<()> {
        let urls = git::git(wt, &["remote", "get-url", "--push", "--all", "origin"])
            .context("Cannot resolve push destination")?;
        let endpoint = destination(&self.repo, &urls)?;
        let device = wt.to_str().and_then(crate::devices::split);
        let local_gh;
        let gh = if let Some((name, _)) = device.filter(|_| endpoint.starts_with("https://")) {
            local_gh = crate::devices::hello(crate::devices::get(name)?).await?;
            Path::new(
                local_gh["programs"]["gh"]
                    .as_str()
                    .context("gh missing on worker device")?,
            )
        } else {
            gh
        };
        let mut args = push_options(&endpoint, gh)?;
        // An explicit URL must not also resolve as a configured remote name.
        ensure!(
            !git::git(wt, &["remote"])?
                .lines()
                .any(|name| name == endpoint),
            "Push URL shadows a named remote"
        );
        // Check rewriting of the explicit URL too (including pushInsteadOf).
        let key = format!("council-{}", uuid::Uuid::new_v4().simple());
        let resolved = git::git(
            wt,
            &[
                "-c",
                &format!("remote.{key}.url={endpoint}"),
                "remote",
                "get-url",
                "--push",
                "--all",
                &key,
            ],
        )?;
        ensure!(
            destination(&self.repo, &resolved)? == endpoint,
            "Push destination was rewritten"
        );
        let head = assigned_head(wt, &self.branch)?;
        args.extend(self.push_args(&head, &urls)?);
        git::git(wt, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
        Ok(())
    }

    pub async fn publish(&self, st: &AppState, t: &Thread) -> Result<()> {
        github::enabled(st)?;
        let gh = github::gh_program(st)?;
        ensure!(
            &super::review_gate(st, t).await? == self,
            "Publication target changed during confirmation. Check the new review."
        );
        if let Some(wt) = &self.worktree {
            let wt = Path::new(wt);
            let mut run = |args: &[&str]| git::git(wt, args);
            let before = self.tracking(&mut run)?;
            self.push(wt, &gh).await?;
            let confirmed = github::branch_head(st, &self.repo, &self.branch).await?;
            return self.confirm_tracking(before, confirmed.as_deref(), &mut run);
        }
        self.verify_remote(st).await
    }

    pub async fn verify_remote(&self, st: &AppState) -> Result<()> {
        self.check_remote(
            github::branch_head(st, &self.repo, &self.branch)
                .await?
                .as_deref(),
        )
    }

    fn check_remote(&self, confirmed: Option<&str>) -> Result<()> {
        ensure!(
            valid_sha(&self.sha) && confirmed == Some(&self.sha),
            "GitHub branch differs from the reviewed commit. Review again."
        );
        Ok(())
    }

    fn check_url(&self, url: &str) -> Result<()> {
        let prefix = format!("https://github.com/{}/pull/", self.repo);
        ensure!(
            url.get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(&prefix))
                && url[prefix.len()..].parse::<u64>().is_ok_and(|n| n > 0),
            "Unexpected GitHub PR destination"
        );
        Ok(())
    }

    fn check_pr(&self, url: &str, pr: &Value, require_head: bool) -> Result<()> {
        self.check_url(url)?;
        if pr["url"] != url
            || pr["state"] != "OPEN"
            || pr["isCrossRepository"] != false
            || pr["headRefName"] != self.branch
            || pr["baseRefName"] != self.base
            || (require_head && pr["headRefOid"] != self.sha)
            || (self.worktree.is_none() && pr["isDraft"] != true)
        {
            bail!("PR does not match the reviewed worker target");
        }
        Ok(())
    }

    pub async fn verify_pr(&self, st: &AppState, url: &str, require_head: bool) -> Result<()> {
        self.check_url(url)?;
        let fields = "url,state,isDraft,isCrossRepository,headRefName,baseRefName,headRefOid";
        let raw = github::gh(st, &["pr", "view", url, "--json", fields].map(String::from)).await?;
        self.check_pr(url, &serde_json::from_str(&raw)?, require_head)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const SHA: &str = "1111111111111111111111111111111111111111";
    const OTHER: &str = "2222222222222222222222222222222222222222";
    const URL: &str = "https://github.com/owner/project.git";

    fn target() -> Target {
        Target {
            repo: "owner/project".into(),
            branch: "codex/topic".into(),
            base: "main".into(),
            sha: SHA.into(),
            worktree: Some("@fixture:~/work".into()),
            pr: None,
        }
    }

    #[test]
    fn detached_or_switched_checkout_cannot_supply_a_review() {
        for wrong in [
            "",
            "HEAD",
            "refs/heads/main",
            "refs/tags/codex/topic",
            "refs/heads/codex/other",
        ] {
            assert!(check_assignment("codex/topic", wrong, SHA).is_err());
        }
        assert!(check_assignment("codex/topic", "refs/heads/codex/topic", "1234567").is_err());
        assert_eq!(
            check_assignment("codex/topic", "refs/heads/codex/topic", SHA).unwrap(),
            SHA
        );
    }

    #[test]
    fn review_is_bound_to_the_destination_base_branch_and_full_sha() {
        let t = target();
        let review = json!({"commit":SHA,"expected_sha":SHA,"branch":"codex/topic","base":"main","repo":"owner/project"});
        t.validate(&review).unwrap();
        let mut legacy = review.clone();
        legacy.as_object_mut().unwrap().remove("expected_sha");
        assert!(t.validate(&legacy).is_err());
        for (key, value) in [
            ("repo", "fork/project"),
            ("branch", "codex/other"),
            ("base", "release"),
            ("commit", OTHER),
            ("expected_sha", OTHER),
        ] {
            let mut changed = review.clone();
            changed[key] = json!(value);
            assert!(t.validate(&changed).is_err());
        }
        assert!(t
            .validate(&json!({"commit":SHA,"branch":"codex/topic"}))
            .is_err());
    }

    #[test]
    fn tracking_is_scoped_and_only_advances_after_remote_confirmation() {
        const REF: &str = "refs/remotes/origin/codex/topic";
        const SPEC: &str = "+refs/heads/*:refs/remotes/origin/*";
        let t = target();
        let old = format!("{REF} {OTHER} ");
        for (fetch, spec, refs, confirmed, ok) in [
            (URL, SPEC, "", Some(SHA), true),
            (URL, SPEC, old.as_str(), Some(SHA), true),
            (URL, SPEC, old.as_str(), None, false),
            (URL, SPEC, old.as_str(), Some(OTHER), false),
            (
                "https://github.com/fork/project",
                SPEC,
                "",
                Some(SHA),
                false,
            ),
            (
                URL,
                "+refs/heads/main:refs/remotes/origin/codex/topic",
                "",
                Some(SHA),
                false,
            ),
            (
                URL,
                SPEC,
                &format!("{old}refs/remotes/origin/main"),
                Some(SHA),
                false,
            ),
            (URL, SPEC, &format!("{REF}/child {OTHER}"), Some(SHA), false),
        ] {
            let mut updates = 0;
            let mut fake_git = |args: &[&str]| -> Result<String> {
                match args {
                    ["remote", "get-url", "--all", "origin"] => Ok(fetch.into()),
                    ["config", "--get-all", "remote.origin.fetch"] => Ok(spec.into()),
                    ["for-each-ref", _, REF] => Ok(refs.into()),
                    ["update-ref", "--no-deref", REF, SHA, previous] => {
                        assert_eq!(
                            *previous,
                            if refs.is_empty() {
                                "0".repeat(40)
                            } else {
                                OTHER.into()
                            }
                        );
                        updates += 1;
                        Ok(String::new())
                    }
                    _ => panic!("unexpected git call {args:?}"),
                }
            };
            let result = t
                .tracking(&mut fake_git)
                .and_then(|before| t.confirm_tracking(before, confirmed, &mut fake_git));
            assert_eq!(result.is_ok(), ok);
            assert_eq!(updates, usize::from(ok));
        }
        let absent = Tracking {
            reference: REF.into(),
            previous: "0".repeat(40),
        };
        assert!(t
            .confirm_tracking(absent, Some(SHA), &mut |args| match args[0] {
                "remote" => Ok(URL.into()),
                "config" => Ok(SPEC.into()),
                "for-each-ref" => Ok(old.clone()),
                _ => panic!("must not overwrite a concurrent fetch"),
            })
            .is_err());
    }

    #[test]
    fn exact_url_redirect_policy_wins_in_git_without_network() {
        // Ask Git itself to resolve conflicting settings, without a repository,
        // user configuration, transport, helper invocation or credentials.
        for endpoint in [URL, "https://github.com/owner/project"] {
            let options = push_options(endpoint, Path::new("/fixture/gh")).unwrap();
            for url in [endpoint.to_string(), format!("{endpoint}/")] {
                let resolve = |extra: &[String]| {
                    let output = std::process::Command::new("git")
                        .current_dir("/")
                        .env_clear()
                        .env("GIT_CONFIG_NOSYSTEM", "1")
                        .env("GIT_CONFIG_GLOBAL", "/dev/null")
                        .args([
                            "-c",
                            "http.https://github.com.followRedirects=true",
                            "-c",
                            &format!("http.{endpoint}.followRedirects=true"),
                            "-c",
                            &format!("http.{endpoint}/.followRedirects=true"),
                            "-c",
                            "http.followRedirects=false",
                        ])
                        .args(extra)
                        .args(["config", "--get-urlmatch", "http.followRedirects", &url])
                        .output()
                        .unwrap();
                    assert!(output.status.success());
                    String::from_utf8(output.stdout).unwrap().trim().to_owned()
                };
                assert_eq!(resolve(&[]), "true");
                assert_eq!(resolve(&options), "false");
            }
        }
    }

    #[test]
    fn gh_helper_is_scoped_to_the_verified_https_push() {
        let t = target();
        let fake = Path::new("/fixture/bin/gh");
        let mut args = push_options(URL, fake).unwrap();
        args.extend(t.push_args(SHA, URL).unwrap());
        assert_eq!(
            args,
            [
                "-c",
                "http.followRedirects=false",
                "-c",
                &format!("http.{URL}.followRedirects=false"),
                "-c",
                &format!("http.{URL}/.followRedirects=false"),
                "-c",
                "credential.helper=",
                "-c",
                "credential.https://github.com.helper=",
                "-c",
                "credential.https://github.com.helper=/fixture/bin/gh auth git-credential",
                "push",
                "--no-follow-tags",
                "--recurse-submodules=no",
                "--",
                URL,
                &format!("{SHA}:refs/heads/codex/topic"),
            ]
        );
        assert!(push_options("git@github.com:owner/project", fake)
            .unwrap()
            .is_empty());
        for bad in [
            "gh",
            "/tmp/gh;other",
            "/tmp/gh extra",
            "/bin/$cmd",
            r"/bin/gh\x",
        ] {
            assert!(push_options(URL, Path::new(bad)).is_err());
        }
    }

    #[test]
    fn push_pins_sha_and_rejects_moved_head_wrong_or_multiple_destinations() {
        let mut t = target();
        for url in [
            URL,
            "git@github.com:owner/project.git",
            "ssh://git@github.com/owner/project",
        ] {
            let args = t.push_args(SHA, url).unwrap();
            assert_eq!(
                args,
                [
                    "push",
                    "--no-follow-tags",
                    "--recurse-submodules=no",
                    "--",
                    url,
                    &format!("{SHA}:refs/heads/codex/topic")
                ]
            );
        }
        assert!(t.push_args(OTHER, URL).is_err());
        for url in [
            "",
            "git@github.com:other/project.git",
            "https://github.com/owner/project.git/extra",
            "https://github.com.example.com/owner/project.git",
            "https://github.com/owner/project.git\nhttps://github.com/other/project.git",
            "file:///fixture",
            "https://github.com/owner/project.git?x=y",
        ] {
            assert!(t.push_args(SHA, url).is_err());
        }
        for branch in [
            "main",
            "+topic",
            "topic:main",
            "--force",
            "refs/heads/main",
            "../topic",
        ] {
            t.branch = branch.into();
            assert!(t.push_args(SHA, URL).is_err());
        }
    }

    #[test]
    fn pr_verification_rejects_forks_swapped_targets_and_stale_commits() {
        let mut t = target();
        let url = "https://github.com/owner/project/pull/27";
        let pr = json!({"url":url,"state":"OPEN","headRefName":"codex/topic","headRefOid":SHA,"baseRefName":"main","isCrossRepository":false,"isDraft":false});
        t.check_pr(url, &pr, true).unwrap();
        for (k, v) in [
            ("headRefOid", json!(OTHER)),
            ("state", json!("CLOSED")),
            ("isCrossRepository", json!(true)),
            ("headRefName", json!("codex/other")),
            ("baseRefName", json!("other")),
        ] {
            let mut bad = pr.clone();
            bad[k] = v;
            assert!(t.check_pr(url, &bad, true).is_err());
        }
        assert!(t
            .check_url("https://github.com/fork/project/pull/27")
            .is_err());
        t.worktree = None;
        assert!(t.check_pr(url, &pr, true).is_err());
    }
}
