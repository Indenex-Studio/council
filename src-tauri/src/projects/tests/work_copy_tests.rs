//! Unapproved commits are copied to the project's private repository, where nothing acts on them.
use super::publication_tests::local_fixture;
use super::*;
use std::fs;

const REFS: &str = "refs/council/unapproved/";

struct Here {
    d: tempfile::TempDir,
    st: Arc<AppState>,
    sink: Sink,
    t: Thread,
    wt: PathBuf,
    bare: PathBuf,
}

/// A local worker with one commit of its own, which nobody has reviewed.
fn fixture() -> Here {
    let (d, st, sink, t, _) = local_fixture();
    st.settings.write().unwrap().github_enabled = true;
    st.settings.write().unwrap().notifications = false;
    let wt = d.path().join("worker");
    let bare = st.paths.runtime.join("test-origin.git");
    git::git(&wt, &["init", "-q", "--bare", bare.to_str().unwrap()]).unwrap();
    // As if fetched: GitHub's base is the local base.
    git::git(&wt, &["update-ref", "refs/remotes/origin/main", "main"]).unwrap();
    let here = Here { d, st, sink, t, wt, bare };
    here.commit("work");
    here
}

impl Here {
    fn commit(&self, what: &str) -> String {
        git::git(&self.wt, &["commit", "--allow-empty", "-qm", what]).unwrap();
        publication::local_head(&self.t).unwrap()
    }
    /// Every ref on GitHub, with its commit.
    fn refs(&self) -> Vec<(String, String)> {
        git::git(&self.bare, &["for-each-ref", "--format=%(refname) %(objectname)"]).unwrap()
            .lines().map(|l| l.split_once(' ').unwrap()).map(|(r, c)| (r.into(), c.into())).collect()
    }
    fn said(&self, what: &str) -> usize {
        self.st.store.items(&self.t.id, None).unwrap().iter().filter(|i| i.text.contains(what)).count()
    }
    async fn pass(&self) {
        // Every pass may try again at once.
        self.st.claude_polls.lock().unwrap().clear();
        work_copy::run(&self.st, &self.sink).await;
    }
}

#[tokio::test]
async fn unapproved_commits_are_copied_out_of_sight() {
    let h = fixture();
    let first = publication::local_head(&h.t).unwrap();
    let before = serde_json::to_value(delivery_of(&h.t)).unwrap();
    h.pass().await;
    let refs = h.refs();
    assert_eq!(refs.len(), 1, "{refs:?}");
    assert!(refs[0].0.starts_with(&format!("{REFS}t{}-", h.t.number)) && refs[0].1 == first, "{refs:?}");
    assert_eq!(h.said(&format!("https://github.com/org/demo/commit/{first}")), 1);
    // Nothing else changed on GitHub, and the work is as unpublished as before.
    for file in ["writes", "creates", "created", "label-writes"] {
        assert!(!h.d.path().join(file).exists(), "wrote {file}");
    }
    assert_eq!(serde_json::to_value(delivery_of(&h.t)).unwrap(), before);
    assert!(!delivery_of(&h.t).unwrap().pushed && h.st.store.thread(&h.t.id).unwrap().pr_url.is_none());

    // The same commit isn't pushed twice.
    fs::remove_file(h.st.paths.runtime.join("push.trace")).unwrap();
    h.pass().await;
    assert!(!h.st.paths.runtime.join("push.trace").exists());

    // More work goes to the same copy, without another word.
    let second = h.commit("more");
    h.pass().await;
    assert_eq!(h.refs(), [(refs[0].0.clone(), second.clone())]);
    assert_eq!(h.said("Council keeps a copy"), 1);

    // Rewritten work gets a copy of its own. The old one stays.
    git::git(&h.wt, &["commit", "--amend", "--allow-empty", "-qm", "rewritten"]).unwrap();
    let third = publication::local_head(&h.t).unwrap();
    h.pass().await;
    let mut commits: Vec<String> = h.refs().into_iter().map(|r| { assert!(r.0.starts_with(REFS)); r.1 }).collect();
    let mut want = vec![second, third];
    (commits.sort(), want.sort());
    assert_eq!(commits, want);
}

#[tokio::test]
async fn work_is_not_copied_where_it_should_stay_here() {
    type Change = fn(&Here);
    let cases: [(&str, Change, &str); 13] = [
        ("public", |h| fs::write(h.d.path().join("visibility"), "public").unwrap(), "isn't a private repository"),
        ("internal", |h| fs::write(h.d.path().join("visibility"), "internal").unwrap(), "isn't a private repository"),
        ("asks first", |h| h.st.settings.write().unwrap().github_confirm_writes = true, ""),
        ("switched off", |h| h.st.settings.write().unwrap().copy_unapproved_work = false, ""),
        ("no GitHub", |h| h.st.settings.write().unwrap().github_enabled = false, ""),
        ("unpushed base", |h| {
            // The user's own commits on main, which the worker started from.
            git::git(&h.d.path().join("repo"), &["commit", "--allow-empty", "-qm", "private"]).unwrap();
            git::git(&h.wt, &["merge", "-q", "--no-edit", "main"]).unwrap();
        }, "aren't on GitHub"),
        ("merged commits that the user took off main again", |h| {
            let repo = h.d.path().join("repo");
            git::git(&repo, &["commit", "--allow-empty", "-qm", "private"]).unwrap();
            git::git(&h.wt, &["merge", "-q", "--no-edit", "main"]).unwrap();
            git::git(&repo, &["reset", "-q", "--hard", "origin/main"]).unwrap();
        }, "aren't on GitHub"),
        ("started from such commits", |h| {
            let repo = h.d.path().join("repo");
            git::git(&repo, &["commit", "--allow-empty", "-qm", "private"]).unwrap();
            git::git(&repo, &["worktree", "remove", "--force", h.wt.to_str().unwrap()]).unwrap();
            git::git(&repo, &["branch", "-qD", "codex/task"]).unwrap();
            git::add_worktree(&repo, &h.wt, "codex/task", "main").unwrap();
            git::git(&repo, &["reset", "-q", "--hard", "origin/main"]).unwrap();
            // Only the worker's branch still remembers where it began.
            git::git(&repo, &["reflog", "expire", "--expire=now", "--expire-unreachable=now", "refs/heads/main"]).unwrap();
            h.commit("work");
        }, "aren't on GitHub"),
        ("base renamed", |h| { git::git(&h.d.path().join("repo"), &["branch", "-m", "main", "trunk"]).unwrap(); }, "aren't on GitHub"),
        ("other origin", |h| { git::git(&h.wt, &["remote", "set-url", "--push", "origin", "https://github.com/org/other.git"]).unwrap(); }, "differs from the approved"),
        ("read only", |h| { h.st.store.conn().execute("UPDATE threads SET profile='read_only' WHERE id=?1", [&h.t.id]).unwrap(); }, ""),
        ("done", |h| h.st.store.set_thread_status(&h.t.id, "done", None).unwrap(), ""),
        ("already on GitHub", |h| { git::git(&h.wt, &["update-ref", "refs/remotes/origin/codex/task", "HEAD"]).unwrap(); }, ""),
    ];
    for (name, change, why) in cases {
        let h = fixture();
        change(&h);
        h.pass().await;
        h.pass().await;
        assert!(h.refs().is_empty() && !h.st.paths.runtime.join("push.trace").exists(), "{name}: pushed");
        assert_eq!(h.said("only on this computer"), usize::from(!why.is_empty()), "{name}");
        assert_eq!(h.said(why) > 0, true, "{name}");
    }
}

/// A repository that is made public after the first copy gets no more of them.
#[tokio::test]
async fn a_repository_made_public_gets_no_more_copies() {
    let h = fixture();
    h.pass().await;
    let copied = h.refs();
    assert_eq!(copied.len(), 1);
    fs::write(h.d.path().join("visibility"), "public").unwrap();
    h.commit("more");
    h.pass().await;
    assert_eq!(h.refs(), copied);
    assert_eq!(h.said("If it contains a password or key, replace that"), 1);
    assert_eq!((h.said(&format!("git push origin --delete {}", copied[0].0)), h.said("This worker's commits are only")), (1, 0));
}

/// Looking costs several Git calls, so a commit that stays here isn't looked at in every pass.
#[tokio::test]
async fn a_base_that_is_pushed_later_is_noticed() {
    let h = fixture();
    let repo = h.d.path().join("repo");
    git::git(&repo, &["commit", "--allow-empty", "-qm", "private"]).unwrap();
    git::git(&h.wt, &["merge", "-q", "--no-edit", "main"]).unwrap();
    h.pass().await;
    assert_eq!((h.refs().len(), h.said("aren't on GitHub")), (0, 1));
    git::git(&h.wt, &["update-ref", "refs/remotes/origin/main", "main"]).unwrap();
    work_copy::run(&h.st, &h.sink).await;
    assert!(h.refs().is_empty(), "looked again at once");
    h.st.claude_polls.lock().unwrap().values_mut().for_each(|at| *at -= 10 * 60_000);
    work_copy::run(&h.st, &h.sink).await;
    assert_eq!(h.refs().len(), 1);
    // A new commit doesn't wait.
    let newer = h.commit("more");
    work_copy::run(&h.st, &h.sink).await;
    assert_eq!(h.refs()[0].1, newer);
}
