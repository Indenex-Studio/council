//! Trusted host side of council.shadow.v1. Keep the staged directory private.
//! Inspect before obtaining the synchronous T217/T225 snapshot. A failed
//! inspection cannot discard authenticated failures held by that snapshot.

use crate::{bridge, eligibility, evidence};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Profile<'a> {
    pub policy_revision: &'a str,
    pub environment: &'a str,
    pub toolchain: &'a str,
    pub dependencies: &'a str,
}

/// Single-use value. Only the host can launch the reviewed child. There is
/// no constructor from a candidate plan, JSON report or claimed verdict.
pub(crate) struct Inspection<'a> {
    profile: Option<Profile<'a>>,
    plan: Option<Vec<u8>>,
}

pub(crate) fn inspect<'a>(repo: &Path, profile: Option<Profile<'a>>) -> Inspection<'a> {
    let plan = profile.and_then(|pins| {
        if !repo.is_absolute() {
            return None;
        }
        let work = Path::new(env!("CARGO_MANIFEST_DIR"));
        let child = Command::new("/usr/bin/python3")
            .env_clear()
            .current_dir(work)
            .args(["-I", "-B", "shadow_host.py"])
            .arg(repo)
            .args([pins.policy_revision, pins.environment, pins.toolchain, pins.dependencies])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output().ok()?;
        if child.status.success() && (1..=(1 << 20)).contains(&child.stdout.len()) {
            Some(child.stdout)
        } else {
            None
        }
    });
    Inspection { profile, plan }
}

impl Inspection<'_> {
    // The host may bind the exact bare plan for T217. Never reserialize it.
    pub(crate) fn plan(&self) -> Option<&[u8]> {
        self.plan.as_deref()
    }

    fn bind<'a>(
        &self,
        candidate: bridge::Candidate<'a>,
        current: Option<Profile<'_>>,
    ) -> bridge::Candidate<'a> {
        let matches = current.is_some() && current == self.profile
            && self.plan() == Some(candidate.plan);
        // Invalidate only the proposed plan. The original host batch still
        // reaches T202 and T225 even on deferral, timeout or stale controls.
        bridge::Candidate {
            plan: if matches { candidate.plan } else { &[] },
            results: candidate.results,
        }
    }

    pub(crate) fn evaluate(
        self,
        candidate: bridge::Candidate<'_>,
        current: Option<Profile<'_>>,
        host: Option<bridge::Observations<'_>>,
        cache: &mut evidence::BlobCache<impl evidence::BlobStore>,
        journal: &mut impl eligibility::Storage,
    ) -> bridge::Verdict {
        bridge::evaluate(self.bind(candidate, current), host, cache, journal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::Candidate;

    #[test]
    fn exact_plan_and_separate_results() {
        let pins = Profile {
            policy_revision: "p", environment: "e", toolchain: "t", dependencies: "d",
        };
        let plan = b"{\n  \"schema_version\" : 1\n}";
        let results: &[&[u8]] = &[b" { \"outcome\":\"passed\" }\n", b"\t{}"];
        let observation = Inspection { profile: Some(pins), plan: Some(plan.to_vec()) };
        let bound = observation.bind(Candidate { plan, results }, Some(pins));
        assert!(std::ptr::eq(bound.results, results));
        assert_eq!(bound.plan, plan);
        let stale = Profile { environment: "changed", ..pins };
        for current in [None, Some(stale)] {
            assert!(observation.bind(Candidate { plan, results }, current).plan.is_empty());
        }
        let edited = Candidate { plan: b"{\"schema_version\":1}", results };
        assert!(observation.bind(edited, Some(pins)).plan.is_empty());
    }

    #[test]
    fn missing_profile_preserves_authenticated_failure() {
        use crate::eligibility as gate;
        struct Store(bool);
        impl gate::Storage for Store {
            fn update<'a>(
                &'a mut self, target: &gate::Target<'a>, change: gate::Change,
                apply: impl FnOnce(gate::Snapshot<'a>) -> Result<gate::History, gate::Unavailable>,
            ) -> Result<gate::Checkpoint<'a>, gate::Unavailable> {
                assert!(change == gate::Change::ConfirmFailure);
                let host = gate::Checkpoint { scope: target.scope, epoch: 17, revision: 1 };
                let state = apply(gate::Snapshot { host, journal: host, history: gate::History::Unseen })?;
                self.0 = state == gate::History::Failed;
                Ok(gate::Checkpoint { revision: 2, ..host })
            }
        }
        let policy = evidence::sha256(b"fixture");
        let binding = evidence::sha256(b"stale");
        let target = gate::Target {
            scope: gate::Scope { project: "mock", trust_domain: "local", repository: "mock/repo" },
            branch: "fixture", base_branch: "main", head_generation: 1,
            source_revision: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            base_revision: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            integration_candidate: "cccccccccccccccccccccccccccccccccccccccc",
            policy_revision: &policy, plan_binding: &binding,
        };
        let host = bridge::Observations {
            plan: b"{}", runs: Default::default(), reviews: gate::Reviews::Unknown, approval: None,
            current: gate::Current {
                target, ci: gate::Ci::Failed(gate::ConfirmedFailure(target)),
                worker: gate::Actor {
                    principal: "w", account: "a", thread: "t", session: "s",
                    generation: 1, provider: gate::Provider::Codex,
                },
                shadow_enabled: true, now_ms: 1,
            },
            policy: gate::Policy {
                revision: &policy, plan_binding: &binding, required: &["fixture"],
                minimum_reviews: 1, cross_provider: true,
            },
        };
        // No artifact access is allowed while processing this failure.
        struct NoArtifacts;
        impl evidence::BlobStore for NoArtifacts {
            fn read(&mut self, _: evidence::Scope<'_>, _: &str, _: u64)
                -> Result<Option<Vec<u8>>, evidence::BlobError> { unreachable!() }
            fn inventory(&mut self, _: evidence::Scope<'_>, _: usize)
                -> Result<Vec<(String, u64)>, evidence::BlobError> { unreachable!() }
            fn replace(&mut self, _: evidence::Scope<'_>, _: &str, _: &[u8], _: &[&str])
                -> Result<(), evidence::BlobError> { unreachable!() }
        }
        let mut cache = evidence::BlobCache::new(NoArtifacts, 1, 64);
        let mut store = Store(false);
        let disposition = inspect(Path::new("/unused"), None).evaluate(
            Candidate { plan: b"{}", results: &[] }, None, Some(host), &mut cache, &mut store,
        );
        assert_eq!(disposition, bridge::Verdict::Blocked);
        assert!(store.0);
    }
}
