use super::*;
use crate::projects::worktree_cleanup as cleanup;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const PR: &str = "https://github.com/org/demo/pull/7";

struct Desk {
    home: tempfile::TempDir,
    repo: PathBuf,
    st: Arc<AppState>,
    project: Project,
}

fn run(dir: &Path, args: &[&str]) -> String {
    workspace::git(dir, args).unwrap_or_else(|e| panic!("git {args:?}: {e:#}"))
}

/// A project with a GitHub stand-in and a `gh` that answers from `<home>/pr.json`.
fn desk() -> Desk {
    let home = tempfile::tempdir().unwrap();
    let (repo, origin) = (home.path().join("repo"), home.path().join("origin.git"));
    run(home.path(), &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
    run(home.path(), &["init", "-q", "-b", "main", repo.to_str().unwrap()]);
    for (k, v) in [("user.name", "t"), ("user.email", "t@example.com")] {
        run(&repo, &["config", k, v]);
    }
    fs::write(repo.join("a.txt"), "one\n").unwrap();
    fs::write(repo.join(".gitignore"), "target/\n*.secret\n").unwrap();
    run(&repo, &["add", "."]);
    run(&repo, &["commit", "-qm", "init"]);
    run(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
    run(&repo, &["push", "-q", "-u", "origin", "main"]);
    let gh = home.path().join("gh");
    fs::write(&gh, format!("#!/bin/sh\ncat '{}'\n", home.path().join("pr.json").display())).unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    let paths = Paths::under(home.path());
    paths.ensure().unwrap();
    let settings = Settings { github_enabled: true, gh_path: gh.to_string_lossy().into_owned(), ..Default::default() };
    let st = Arc::new(AppState::new(paths, Store::in_memory().unwrap(), settings));
    let project = st.store.create_project(&ProjectInput {
        name: "Demo".into(), short: "dm".into(), repo_path: Some(repo.to_string_lossy().into_owned()),
        base_branch: Some("main".into()), github_repo: Some("org/demo".into()), ..Default::default()
    }).unwrap();
    Desk { home, repo, st, project }
}

impl Desk {
    /// A worker that was marked done ten days ago, and its folder.
    fn worker(&self, branch: &str) -> (Thread, PathBuf) {
        let t = self.st.store.create_thread(&self.project.id, branch, "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        let wt = worktree_dir(&self.st, &self.project.id, branch);
        git::add_worktree(&self.repo, &wt, branch, "main").unwrap();
        self.st.store.reserve_branch(&t.id, &self.project, branch, "main").unwrap();
        self.st.store.set_thread_worktree(&t.id, wt.to_str().unwrap(), Some(branch), Some("main")).unwrap();
        self.rest(&t, "done");
        (self.st.store.thread(&t.id).unwrap(), wt)
    }

    fn rest(&self, t: &Thread, status: &str) {
        self.st.store.conn().execute("UPDATE threads SET status=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![t.id, status, crate::store::now_ms() - 10 * 24 * 60 * 60_000]).unwrap();
    }

    fn commit(&self, wt: &Path, file: &str) -> String {
        fs::write(wt.join(file), file).unwrap();
        run(wt, &["add", file]);
        run(wt, &["commit", "-qm", file]);
        run(wt, &["rev-parse", "HEAD"])
    }

    fn pull_request(&self, t: &Thread, state: &str, head: &str) {
        self.st.store.conn().execute("UPDATE threads SET pr_url=?2 WHERE id=?1", [&t.id, PR]).unwrap();
        fs::write(self.home.path().join("pr.json"), json!({"url": PR, "state": state, "isDraft": false, "headRefOid": head, "labels": []}).to_string()).unwrap();
    }

    /// Heartbeat passes, as if the wait between two looks were over.
    async fn pass(&self) {
        for _ in 0..4 {
            self.st.claude_polls.lock().unwrap().clear();
            cleanup::run(&self.st, &self.st.sink()).await;
        }
    }

    async fn survey(&self) -> cleanup::Survey {
        cleanup::start_survey(&self.st).unwrap();
        self.until("looked").await
    }

    async fn until(&self, phase: &str) -> cleanup::Survey {
        for _ in 0..1000 {
            let s = cleanup::current(&self.st);
            if s.phase == phase { return s }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never {phase}");
    }

    async fn reason(&self, t: &Thread) -> Option<&'static str> {
        let s = self.survey().await;
        assert_eq!(s.error, None);
        s.rows.iter().find(|r| r.id == t.id).expect("listed").keep.as_ref().map(|k| k.key)
    }

    fn sql(&self, sql: &str, id: &str) {
        self.st.store.conn().execute(sql, [id]).unwrap();
    }
}

#[tokio::test]
async fn merged_work_loses_its_folder_and_gets_it_back() {
    let d = desk();
    let (t, wt) = d.worker("claude/merged");
    let head = d.commit(&wt, "new.txt");
    // GitHub squashed it, so its commit isn't in main.
    d.pull_request(&t, "MERGED", &head);
    for dir in ["target", ".council-tmp", ".codex"] {
        fs::create_dir(wt.join(dir)).unwrap();
        fs::write(wt.join(dir).join("x"), [1u8; 9000]).unwrap();
    }
    fs::write(wt.join("AGENTS.md"), "rules").unwrap();
    d.pass().await;
    assert!(!wt.exists());
    assert_eq!(run(&d.repo, &["rev-parse", "refs/heads/claude/merged"]), head, "the branch stays");
    assert!(!run(&d.repo, &["worktree", "list"]).contains("merged"));
    assert!(d.st.store.items(&t.id, None).unwrap().iter().any(|i| i.text.contains("removed this worker's folder")));

    // Nothing that reads the worker takes the missing folder for a fault.
    let v = thread_view(&d.st, &t.id, Some(0), None, None).await.unwrap();
    assert_eq!((v.git_error, v.dirty), (None, Some(false)));
    assert!(changes(&d.st, &t.id).unwrap_err().to_string().contains("removed this worker's folder"));

    // Going on after all: every launch prepares the folder first.
    let account = Account { id: "a".into(), kind: BackendKind::Claude, name: "a".into(), folder: None };
    let mut spec = LaunchSpec::chat_seat("claude".into(), account, wt.clone());
    launch::prepare(&d.st, &t, d.repo.to_str(), &mut spec).await.unwrap();
    assert_eq!(run(&wt, &["rev-parse", "HEAD"]), head);
    assert!(wt.join("new.txt").is_file());
    workspace::inspect_local(&wt, &d.repo, "claude/merged").unwrap();
    assert_eq!(cleanup::removed(&d.st, &t).unwrap(), None);

    // The record can go too when the folder is gone already.
    d.pass().await;
    assert!(!wt.exists());
    remove_thread(&d.st, &t.id, true, false).await.unwrap();
    assert!(d.st.store.thread(&t.id).is_err());
}

#[tokio::test]
async fn a_folder_isnt_made_again_from_a_branch_that_moved_or_when_somebody_else_removed_it() {
    let d = desk();
    let (t, wt) = d.worker("claude/moved");
    d.pass().await;
    assert!(!wt.exists(), "it never changed anything");
    d.commit(&d.repo, "later.txt");
    run(&d.repo, &["branch", "-f", "claude/moved", "main"]);
    assert!(format!("{:#}", cleanup::restore(&d.st, &t, &d.repo, &wt).unwrap_err()).contains("has moved since"));
    assert!(!wt.exists());

    let (t, wt) = d.worker("claude/by-hand");
    run(&d.repo, &["worktree", "remove", wt.to_str().unwrap()]);
    cleanup::restore(&d.st, &t, &d.repo, &wt).unwrap();
    assert!(!wt.exists());
}

#[tokio::test]
async fn folders_from_before_go_only_when_the_user_picks_them() {
    let d = desk();
    let (old, old_wt) = d.worker("claude/old");
    let (kept, kept_wt) = d.worker("claude/kept");
    {
        let c = d.st.store.conn();
        c.execute("DELETE FROM meta WHERE key='worktree_cleanup_since'", []).unwrap();
        cleanup::draw_line(&c).unwrap();
    }
    let (_, new_wt) = d.worker("claude/new");
    // Later starts don't move the line.
    cleanup::draw_line(&d.st.store.conn()).unwrap();
    d.pass().await;
    assert!(old_wt.exists() && kept_wt.exists() && !new_wt.exists());

    assert!(cleanup::remove_picked(&d.st, &[old.id.clone()]).is_err(), "nothing was looked at yet");
    let s = d.survey().await;
    assert_eq!((s.rows.len(), s.unknown), (2, 0));
    assert!(s.rows.iter().all(|r| r.keep.is_none() && r.bytes > 0));
    assert!(cleanup::remove_picked(&d.st, &["other".into()]).is_err());
    // Changed after the list was made: it stays.
    fs::write(kept_wt.join("a.txt"), "changed").unwrap();
    cleanup::remove_picked(&d.st, &[old.id.clone(), kept.id.clone()]).unwrap();
    let s = d.until("removed").await;
    assert_eq!(s.removed, 1);
    assert!(!old_wt.exists());
    assert_eq!(fs::read_to_string(kept_wt.join("a.txt")).unwrap(), "changed");
    assert_eq!(s.rows[0].keep.as_ref().unwrap().key, "uncommitted");
}

#[tokio::test]
async fn zero_days_keeps_every_folder_and_a_paused_project_rests() {
    let d = desk();
    let (_, wt) = d.worker("claude/a");
    d.st.settings.write().unwrap().worktree_keep_days = 0;
    d.pass().await;
    assert!(wt.exists());
    d.st.settings.write().unwrap().worktree_keep_days = 11;
    d.pass().await;
    assert!(wt.exists(), "done for ten days only");
    d.st.settings.write().unwrap().worktree_keep_days = 3;
    d.sql("INSERT INTO project_pauses(project_id,since) VALUES(?1,0)", &d.project.id);
    d.pass().await;
    assert!(wt.exists());
    d.sql("DELETE FROM project_pauses WHERE project_id=?1", &d.project.id);
    d.pass().await;
    assert!(!wt.exists());
}

/// Each of these holds something that isn't anywhere else, or that somebody still waits for.
#[tokio::test]
async fn what_may_be_missed_stays() {
    let d = desk();
    let mut stays = vec![];
    let mut case = |branch: &str, want: &'static str, set: &dyn Fn(&Thread, &Path)| {
        let (t, wt) = d.worker(branch);
        set(&t, &wt);
        stays.push((t, wt, want));
    };
    for status in ["idle", "stopped", "failed", "usage_limit", "waiting_for_you", "queued"] {
        case(&format!("s/{status}"), "unfinished", &|t, _| d.rest(t, status));
    }
    case("recent", "recent", &|t, _| d.sql("UPDATE threads SET updated_at=strftime('%s','now')*1000 WHERE id=?1", &t.id));
    // The rain concept: marked done, but its picture still waits for the user.
    case("rain", "waiting", &|t, _| {
        d.st.store.conn().execute("INSERT INTO visuals(id,project_id,thread_id,kind,file,mime,by_label,by_backend,created_at) VALUES('v',?1,?2,'concept','f','image/png','x','claude',0)", [&t.project_id, &t.id]).unwrap();
    });
    case("question", "waiting", &|t, _| {
        d.st.store.conn().execute("INSERT INTO decisions(id,chat_id,project_id,thread_id,question,options,ts) VALUES('d','',?1,?2,'?','[]',0)", [&t.project_id, &t.id]).unwrap();
    });
    case("changed", "uncommitted", &|_, wt| fs::write(wt.join("a.txt"), "two\n").unwrap());
    case("staged", "uncommitted", &|_, wt| { fs::write(wt.join("b.txt"), "b").unwrap(); run(wt, &["add", "b.txt"]); });
    case("untracked", "uncommitted", &|_, wt| fs::write(wt.join("notes.md"), "n").unwrap());
    case("hidden", "uncommitted", &|_, wt| {
        run(wt, &["update-index", "--assume-unchanged", "a.txt"]);
        fs::write(wt.join("a.txt"), "two\n").unwrap();
    });
    case("skipped", "uncommitted", &|_, wt| {
        run(wt, &["update-index", "--skip-worktree", "a.txt"]);
        fs::write(wt.join("a.txt"), "two\n").unwrap();
    });
    case("ignored", "ignored", &|_, wt| fs::write(wt.join("key.secret"), "k").unwrap());
    case("locked", "uncommitted", &|_, wt| { run(wt, &["worktree", "lock", "."]); });
    case("detached", "unclear", &|_, wt| { run(wt, &["checkout", "-q", "--detach"]); });
    case("local-commit", "unmerged", &|_, wt| { d.commit(wt, "mine.txt"); });
    // On GitHub, and copied there as unapproved work. Neither says that it was approved.
    case("pushed", "unmerged", &|_, wt| {
        d.commit(wt, "pushed.txt");
        run(wt, &["push", "-q", "origin", "HEAD:refs/heads/pushed", "HEAD:refs/council/unapproved/t1/x"]);
        run(wt, &["fetch", "-q", "origin", "refs/council/unapproved/*:refs/remotes/council/*"]);
    });
    case("needed", "needed", &|t, _| {
        let (other, _) = d.worker("dependent");
        d.rest(&other, "queued");
        d.st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,?2)", [&other.id, &json!({"dependencies": [t.id]}).to_string()]).unwrap();
    });
    // A terminal that is open in it.
    let (used, used_wt) = d.worker("in-use");
    let mut shell = std::process::Command::new("sleep").arg("60").current_dir(&used_wt).spawn().unwrap();
    stays.push((used, used_wt, "needed"));

    let s = d.survey().await;
    d.pass().await;
    let _ = (shell.kill(), shell.wait());
    for (t, wt, want) in &stays {
        let row = s.rows.iter().find(|r| r.id == t.id).unwrap();
        assert_eq!(row.keep.as_ref().map(|k| k.key), Some(*want), "{}: {:?}", t.title, row.keep);
        assert!(wt.join(".git").exists(), "{} was removed", t.title);
    }
}

#[tokio::test]
async fn a_pull_request_has_to_be_merged_with_all_of_it() {
    let d = desk();
    let (t, wt) = d.worker("claude/pr");
    let reviewed = d.commit(&wt, "one.txt");
    d.pull_request(&t, "OPEN", &reviewed);
    assert_eq!(d.reason(&t).await, Some("unmerged"));
    d.pull_request(&t, "CLOSED", &reviewed);
    assert_eq!(d.reason(&t).await, Some("unmerged"));
    fs::write(d.home.path().join("pr.json"), "no answer").unwrap();
    assert_eq!(d.reason(&t).await, Some("unclear"));
    let later = d.commit(&wt, "two.txt");
    d.pull_request(&t, "MERGED", &reviewed);
    assert_eq!(d.reason(&t).await, Some("unmerged"), "its last commit came after the merge");
    d.pull_request(&t, "MERGED", &later);
    assert_eq!(d.reason(&t).await, None);
    // Without GitHub nobody can tell.
    d.st.settings.write().unwrap().github_enabled = false;
    assert_eq!(d.reason(&t).await, Some("unclear"));
}

#[tokio::test]
async fn a_folder_without_a_worker_is_counted_and_left_alone() {
    let d = desk();
    let wt = worktree_dir(&d.st, &d.project.id, "claude/stranger");
    git::add_worktree(&d.repo, &wt, "claude/stranger", "main").unwrap();
    let s = d.survey().await;
    assert_eq!((s.rows.len(), s.unknown), (0, 1));
    d.pass().await;
    assert!(wt.exists());
}
