"""Verify this portable T234 delta in RAM. No worktree changes, network or CLIs."""
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def reconstruct():
    pins = json.loads((HERE / "manifest.json").read_text())
    patch = (HERE / pins["patch"]).read_bytes()
    assert hashlib.sha256(patch).hexdigest() == pins["patch_sha256"]
    base = pins["base_commit"]
    with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="council-cutoff-") as ram:
        env = dict(os.environ, GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="file",
                   GIT_INDEX_FILE=str(Path(ram) / "index"))

        def git(*args, data=None):
            return subprocess.run(["git", *args], cwd=ROOT, env=env, input=data,
                                  check=True, stdout=subprocess.PIPE).stdout.decode()

        objects = Path(ram) / "objects"
        objects.mkdir()
        env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = git(
            "rev-parse", "--path-format=absolute", "--git-path", "objects").strip()
        env["GIT_OBJECT_DIRECTORY"] = str(objects)
        assert git("rev-parse", base + "^{tree}").strip() == pins["base_tree"]
        git("read-tree", base)
        git("apply", "--cached", "--whitespace=error-all", "-", data=patch)
        git("diff", "--cached", "--check", base)
        assert git("diff", "--cached", "--name-only", base).splitlines() == pins["changed_files"]
        tree = git("write-tree").strip()
        assert tree == pins["candidate_tree"]
        print("Verified candidate", tree)
        sources = {name: git("show", ":src-tauri/src/" + name + ".rs")
                   for name in ["store/projects", "store/schema", "projects/worker"]}
        git("apply", "--cached", "--reverse", "--whitespace=error-all", "-", data=patch)
        assert git("write-tree").strip() == pins["base_tree"]
        return sources


def check_sql(sources):
    """Execute the actual statements with synthetic bindings. The callback is a rollback witness."""
    store = sources["store/projects"]
    worker = sources["projects/worker"]
    schema = sources["store/schema"]
    assert store.count("capture(&tx, &t, Some(turn))?;") == 1
    assert worker.count(".commit_codex_terminal(") == 1
    assert worker.count("publish_terminal(ctx, monitor, item,") == 2
    assert 'CloudTurn::Done | CloudTurn::Failed(_) => None' in worker
    assert 'monitor.receipt_turn = Some(ctx.stream_turn.clone())' in worker

    def constant(key):
        return re.search(r'const ' + key + r': &str = "([^"]*)"', store)[1]

    def sql(prefix):
        start = store.index('"' + prefix) + 1
        text = store[start:store.index('"', start)]
        for name in ["THREAD_COLS", "ITEM_COLS", "CLOUD_OPEN"]:
            text = text.replace("{" + name + "}", constant(name))
        return text

    def database():
        conn = sqlite3.connect(":memory:", isolation_level=None)
        conn.execute("PRAGMA temp_store=MEMORY")
        conn.execute("PRAGMA foreign_keys=ON")
        return conn

    db = database()
    migrations = re.findall(r'(?ms)^    (?:r#"(.*?)"#|"([^"]*)"),', schema.split("pub fn migrate")[0])
    assert len(migrations) == 24
    for raw, quoted in migrations:
        db.executescript(raw or quoted)
    db.executescript(re.search(r'tx.execute_batch\("(\s*CREATE TABLE IF NOT EXISTS send_routes.*?)"\)',
                               schema, re.S)[1])
    db.execute("INSERT INTO accounts(id,kind,name,created_at) VALUES('a','codex','Fixture',1)")
    db.execute("INSERT INTO projects(id,name,github_repo,created_at) VALUES('p','Test','test/repo',1)")
    db.execute("CREATE TABLE hook_log(worker, generation, turn, status)")
    scan = sql("SELECT id FROM threads WHERE status='stopped' AND kind='worker'")
    active = sql("SELECT id FROM threads WHERE status IN ('starting', 'working', 'waiting_for_you')")
    stop = sql("UPDATE threads SET status = 'stopped', error = CASE")
    interrupt = constant("CODEX_INTERRUPTED")
    claim = sql("UPDATE threads SET generation=generation+1, last_activity=NULL")
    save = sql("UPDATE threads SET cloud_monitor=?3 WHERE id=?1 AND generation=?2 AND cloud=1")
    expire = sql("UPDATE threads SET status='stopped',updated_at=?7,")
    pause = sql("UPDATE thread_items SET status=CASE status")
    complete = sql("UPDATE threads SET status=?7,error=?8,updated_at=?9")
    fifo = sql("UPDATE thread_items SET status=?1 WHERE id=?2 AND thread_id=?3 AND status=?4")
    enqueue = sql("INSERT INTO thread_items(id,thread_id,kind,label,text,data,status,created_at,ref)")
    uncertain = sql("SELECT EXISTS(SELECT 1 FROM thread_items WHERE id=?1 AND thread_id=?2 AND kind='user'")
    notices = sql("UPDATE threads SET cloud_monitor=json_remove(cloud_monitor,'$.recovery.notice_pending')")
    now = 6_000_000
    due = now + 30_000
    old = now - 65 * 60_000
    for n in range(11):
        db.execute("""INSERT INTO threads(id,project_id,number,title,task,backend,account_id,profile,status,
            created_by,branch,base,reserved_repo,cloud,cloud_phase,session_id,generation,started_at,worktree_path)
            VALUES(?,'p',?,'Test','Keep','codex','a',?,'working','user',?,'main','test/repo',1,'sent',?,7,?,'saved')""",
                   (f"w{n}", n+1, "read_only" if n >= 8 else "edit_in_worktree", f"branch-{n}", f"s{n}", old))

    def reopen():
        nonlocal db
        raw = db.serialize()
        db.close()
        db = database()
        db.deserialize(raw)

    def snapshot(n):
        status, raw = db.execute("SELECT status,cloud_monitor FROM threads WHERE id=?", (f"w{n}",)).fetchone()
        return status, json.loads(raw or "{}")

    def observe(n, m):
        assert db.execute(save, (f"w{n}", 9, json.dumps(m), "a", f"s{n}", None)).rowcount == 1

    def cutoff(n, at, generation=9, account="a", session=None, env=None):
        args = (f"w{n}", generation, account, session or f"s{n}", env, due, at)
        changed = db.execute(expire, args).rowcount
        if changed:
            db.execute(pause, args[:2]).fetchall()
        return changed

    for generation in [8, 9]:
        reopen()
        db.execute(pause, (None, None)).fetchall()
        db.execute(stop, (interrupt,))
        assert not db.execute(active).fetchall()
        # Another scan before registration must find the same pending set.
        assert {r[0] for r in db.execute(scan, (interrupt,))} == {f"w{n}" for n in range(8)}
        for n in range(8):
            key = f"w{n}"
            _, monitor = snapshot(n)
            assert db.execute(claim, (key, "a", generation-1)).rowcount == 1
            assert db.execute(claim, (key, "a", generation-1)).rowcount == 0
            if generation == 8:
                monitor = dict(state="stale", passive=True, since=old, last_activity=old, disconnected=True,
                               recovery=dict(deadline_ms=due, manual=False, timed_out=False, account="a",
                                             session=f"s{n}", env=None))
            assert monitor["recovery"]["deadline_ms"] == due and monitor["since"] == old
            monitor["recovery"]["generation"] = generation
            db.execute(sql("UPDATE threads SET status='working',error=NULL WHERE id=?1"), (key,))
            db.execute(sql("UPDATE threads SET cloud_monitor=?2 WHERE id=?1"), (key, json.dumps(monitor)))
    for n in range(8):
        assert cutoff(n, now + 29_000) == cutoff(n, due-1) == 0
        assert cutoff(n, due, generation=8) == cutoff(n, due, account="other") == 0
        assert cutoff(n, due, session="wrong") == cutoff(n, due, env="wrong") == 0
    # Use synthetic post-receipt snapshots. A receipt alone leaves the deadline armed.
    for n in [0, 1]:
        _, m = snapshot(n)
        m.update(passive=False, receipt_turn="turn", receipt_item=f"out-{n}", last_event=due-1000)
        observe(n, m)
        data = json.dumps(dict(session=f"s{n}", account="a", env=None))
        args = (f"out-{n}", "User", "one", data, f"w{n}", now, 9, f"s{n}", "a", None, f"request-{n}")
        assert db.execute(enqueue, args).fetchone()
        assert db.execute(fifo, ("cloud_sending", f"out-{n}", f"w{n}", "cloud_queued", 9)).fetchone()
        try:
            db.execute(enqueue, (f"duplicate-{n}", *args[1:]))
        except sqlite3.IntegrityError:
            pass
        else:
            raise AssertionError("duplicate transport receipt accepted")

    def settle(n, at, outcome="idle", turn="turn", generation=9, row=None, account="a", env=None, session=None):
        _, m = snapshot(n)
        item = row or f"out-{n}"
        session = session or f"s{n}"
        for key in ["recovery", "receipt_turn", "receipt_item"]:
            m.pop(key, None)
        m.update(state="completed" if outcome == "idle" else "failed", last_event=at, disconnected=True)
        args = (f"w{n}", generation, account, session, env, turn, outcome,
                None if outcome == "idle" else "failure", at, json.dumps(m), at, item)
        result = db.execute(complete, args).fetchone()
        if result is None:
            return False
        assert result[9] == outcome
        if not db.execute(uncertain, (item, f"w{n}", session, account, env)).fetchone()[0]:
            delivery = "cloud_sent" if outcome == "idle" else "cloud_failed"
            assert db.execute(fifo, (delivery, item, f"w{n}", "cloud_sending", generation)).fetchone()
        db.execute("INSERT INTO hook_log VALUES(?,?,?,?)", (f"w{n}", generation, turn, outcome))
        return True

    for mismatch in [dict(generation=8), dict(turn="old"), dict(row="other"),
                     dict(account="other"), dict(session="other"), dict(env="other")]:
        assert not settle(0, due-1, **mismatch)
    assert not settle(0, now)
    assert not settle(2, due)  # no matching receipt
    for outcome in ["idle", "failed"]:
        db.execute("BEGIN IMMEDIATE")
        assert settle(0, due-1, outcome)
        assert not settle(0, due-1, outcome)
        assert not cutoff(0, due)
        assert db.execute("SELECT count(*) FROM hook_log").fetchone() == (1,)
        db.execute("ROLLBACK")
        assert db.execute("SELECT count(*) FROM hook_log").fetchone() == (0,)
        assert db.execute("SELECT status FROM thread_items WHERE id='out-0'").fetchone() == ("cloud_sending",)
        assert snapshot(0)[0] == "working" and snapshot(0)[1]["recovery"]["deadline_ms"] == due

    _, healthy = snapshot(0)
    healthy.pop("recovery")
    healthy.update(state="live", disconnected=False, stream_generation=9, last_event=due-1)
    observe(0, healthy)
    assert not cutoff(0, due + 65 * 60_000)
    for n in range(1, 8):
        _, m = snapshot(n)
        m.update(last_busy=due-1, last_check=due-1, transport_error=due-1)
        observe(n, m)
        db.execute("BEGIN IMMEDIATE")
        assert cutoff(n, due) == 1 and cutoff(n, due+1) == 0
        db.execute("COMMIT")
        status, m = snapshot(n)
        assert status == "stopped" and m["recovery"]["timed_out"] and m["since"] == old
    assert db.execute("SELECT count(*) FROM hook_log").fetchone() == (0,)
    assert db.execute("SELECT count(*) FROM threads WHERE profile='read_only' AND generation=7 AND error IS NULL").fetchone() == (3,)
    db.execute("BEGIN IMMEDIATE")
    assert len(db.execute(notices).fetchall()) == 7
    db.execute("ROLLBACK")
    reopen()
    assert len(db.execute(notices).fetchall()) == 7 and not db.execute(notices).fetchall()
    for n, outcome in [(0, "idle"), (1, "failed")]:
        db.execute("BEGIN IMMEDIATE")
        assert settle(n, due+100, outcome) and not settle(n, due+101, outcome)
        db.execute("COMMIT")
    assert db.execute("SELECT count(*) FROM hook_log").fetchone() == (2,)
    assert db.execute("SELECT ref,status FROM thread_items ORDER BY id").fetchall() == [
        ("request-0", "cloud_sent"), ("request-1", "cloud_uncertain")]
    assert db.execute("SELECT count(*) FROM threads WHERE task='Keep' AND worktree_path='saved'").fetchone() == (11,)
    assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
    db.close()
    print("RAM SQLite passed: restart, clock, identity, timeout, notice, FIFO, rollback and terminal deduplication")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without Python optimization so all checks are enabled")
    check_sql(reconstruct())
