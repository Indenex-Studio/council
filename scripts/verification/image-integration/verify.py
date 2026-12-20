"""Exercise image delivery and cloud recovery without building or contacting providers."""
import argparse
import os
from pathlib import Path
import re
import sqlite3
import subprocess

ROOT = Path(__file__).resolve().parents[3]
PR4 = "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34"
T208 = "b0e71c48ea7da903ec8c363cd1afb5ce482511ef"

IMAGE = [
    "backends::turn::tests::codex_image_arguments_keep_paths_session_and_stdin_distinct",
    "chats::tests::concurrent_desktop_remote_ask_retry_uses_exact_prompt",
    "chats::tests::delivers_exact_image_bytes_on_ask_retry_and_group_round",
    "projects::tests::coordinator_and_reviewer_receive_the_same_picture_only_on_verified_seats",
    "projects::tests::partial_image_retry_only_enqueues_outstanding_recipient",
    "projects::tests::worker_closed_queue_is_failed_and_unknown_ack_never_replays",
    "projects::tests::cloud_worker_runs_reconnects_and_takes_follow_ups",
    "projects::tests::claude_cloud_restart_and_delivery",
    "projects::tests::claude_web_unconfirmed_followup_is_not_replayed",
]
RECOVERY = [
    "projects::tests::dispatch_tests::concurrent_followup_claims_and_generation_handoff",
    "projects::tests::dispatch_tests::stale_monitor_cannot_enqueue_or_acknowledge_current_generation",
    "projects::tests::dispatch_tests::running_codex_rechecks_queued_turn_busy_retry_and_passive_drop",
    "projects::tests::dispatch_tests::three_legacy_read_only_codex_sessions_recover_without_dispatch",
]


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def source(path, ref=None):
    if ref is None:
        return (ROOT / path).read_text()
    return subprocess.check_output(["git", "show", f"{ref}:{path}"], cwd=ROOT,
                                   text=True, timeout=5, env=dict(os.environ, GIT_NO_LAZY_FETCH="1"))


def capture(pattern, text):
    match = re.search(pattern, text, re.S)
    require(match, "Store SQL changed. Review the fixture before accepting a result.")
    return match[1]


def recovery_fixture(baseline):
    # Execute the store's statements, not a Python reimplementation of the state machine.
    schema = "src-tauri/src/store/schema.rs"
    cloud = source(schema, T208 if baseline else None)
    image = source(schema, PR4) if baseline else cloud
    store = source("src-tauri/src/store/projects.rs", T208 if baseline else None)
    migrations = re.findall(r'^    (?:r#"(.*?)"#|"([^"]*)"),', cloud.split("\n];")[0], re.M | re.S)
    require(len(migrations) == 24, "Expected Studio 20–22 and T208 23–24")
    extension = capture(r"fn ensure_image_schema\(.*?\{(.*?)\n\}", image)
    additions = re.findall(r'tx.execute_batch\("(.*?)"\)', extension, re.S)
    require(len(additions) == 3, "Check the image schema extension")
    opened = capture(r'const CLOUD_OPEN: &str = "([^"]+)"', store)

    def statement(name):
        sql = capture(r"fn " + name + r'\(.*?format!\(\s*"([^"]+)"', store)
        return sql.replace("{CLOUD_OPEN}", opened).replace("{ITEM_COLS}", "id")

    pause = statement("pause_cloud_rows")
    transition = statement("cloud_transition")
    head = statement("cloud_head")
    db = sqlite3.connect(":memory:")
    db.execute("PRAGMA foreign_keys=ON")
    for version, (raw, plain) in enumerate(migrations, 1):
        db.executescript(raw or plain)
        if version == 22:
            for sql in additions:
                db.executescript(sql)
            db.executescript("""
                INSERT INTO projects(id,name,created_at) VALUES('p','fixture',1);
                INSERT INTO accounts(id,kind,name,created_at) VALUES('a','codex','fixture',1);
                INSERT INTO threads(id,project_id,title,task,backend,account_id,profile,status,
                                    created_by,cloud,cloud_phase,session_id,cloud_env,generation)
                VALUES('t','p','fixture','test','codex','a','edit_in_worktree','idle',
                       'user',1,'sent','session','sandbox',7);
                INSERT INTO send_routes VALUES('send-local',X'01');
                INSERT INTO thread_items(id,thread_id,kind,status,ref,data,created_at)
                VALUES('receipt','t','user','sending','send-local','{"images":["one","two"]}',1);
            """)
    # A local receipt must never become a cloud queue entry, even on the same timeline.
    require(db.execute(head, ("t",)).fetchone() is None, "Local receipt selected for cloud")
    route = '{"session":"session","account":"a","env":"sandbox"}'
    for key, status in [("first", "cloud_sending"), ("second", "cloud_queued"), ("busy", "cloud_retry")]:
        db.execute("INSERT INTO thread_items(id,thread_id,kind,status,data,created_at) "
                   "VALUES(?,'t','user',?,?,2)", (key, status, route))
    require(not db.execute(pause, ("t", 6)).fetchall(), "Stale monitor paused a new generation")
    db.execute(pause, (None, None)).fetchall()
    require(not db.execute(pause, (None, None)).fetchall(), "Recovery was not idempotent")
    states = dict(db.execute("SELECT id,status FROM thread_items"))
    require(states == {"receipt": "sending", "first": "cloud_uncertain",
                       "second": "cloud_pending", "busy": "cloud_rejected"}, "Unsafe restart states")
    require(db.execute("SELECT binding FROM send_routes WHERE id='send-local'").fetchone() == (b"\x01",),
            "Image receipt binding lost")

    def claim(key, before, after, generation=7):
        return db.execute(transition, (after, key, "t", before, generation)).fetchone()

    ack = ("first", "cloud_uncertain", "cloud_acknowledged")
    require(not claim("second", "cloud_pending", "cloud_queued"), "Skipped uncertain FIFO head")
    require(not claim(*ack, generation=6), "Stale generation acknowledged current delivery")
    for column, original in [("account_id", "a"), ("session_id", "session"), ("cloud_env", "sandbox")]:
        db.execute(f"UPDATE threads SET {column}='changed' WHERE id='t'")
        require(not claim(*ack), f"Changed {column} accepted old receipt")
        db.execute(f"UPDATE threads SET {column}=? WHERE id='t'", (original,))
    require(claim(*ack) == ("first",) and not claim(*ack), "Expected exactly one explicit acknowledgement")
    require(db.execute(head, ("t",)).fetchone() == ("second",), "Pending FIFO order changed")
    db.close()
    print("PASS synthetic SQLite restart, recipient changes and FIFO acknowledgement", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", action="store_true", help="PR4 binary plus pinned T208 SQL only")
    parser.add_argument("binary", type=Path, help="existing Council Rust libtest binary for this checkout")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    tests = IMAGE if args.baseline else IMAGE + RECOVERY
    # T208 has two same-named cloud tests. Keep PR4's image rejection assertions in both.
    projects = (ROOT / "src-tauri/src/projects/mod.rs").read_text()
    for name in (IMAGE[6], IMAGE[7]):
        body = capture(r"async fn " + name.split("::")[-1] + r"\(\) \{(.*?)\n    \}", projects)
        require("cannot receive images" in body and "send_routes" in body,
                f"Missing pre-persistence cloud image rejection coverage in {name}")
    recovery_fixture(args.baseline)
    result = subprocess.run([binary, "--exact", "--test-threads=1", *tests],
                            cwd=ROOT / "src-tauri", timeout=75, stdout=subprocess.PIPE, text=True)
    passed = set(re.findall(r"^test (\S+) \.\.\. ok$", result.stdout, re.M))
    missing = sorted(set(tests) - passed)
    require(not result.returncode and not missing, "Missing or failing fixtures: " + ", ".join(missing))
    print(f"PASS {len(tests)} exact offline Rust tests ({'PR4 baseline' if args.baseline else 'integration'})")


if __name__ == "__main__":
    main()
