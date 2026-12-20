"""Council's pinned SQL, run offline, plus the smallest compatible change to it.

The SQL comes out of local git objects and is never retyped here. Python only
mirrors the few Rust branches that choose which statement to run; check.py
asserts that those branches still read the same at the pins.
"""
from contextlib import contextmanager
from functools import cache
from pathlib import Path
import json
import os
import re
import sqlite3
import subprocess

HOST = "cdc50930db40f9eaad43dceb60bf7b9cfc0f0955"
INSTRUCTIONS = "59700dda927cec5733718b9c55b074e52d20a326"


def source(commit, path):
    """Read a pinned file. Never fetches a missing object."""
    shown = subprocess.run(
        ["git", "show", f"{commit}:src-tauri/src/{path}"], cwd=Path(__file__).parent,
        env={**os.environ, "GIT_NO_LAZY_FETCH": "1"}, capture_output=True, text=True)
    if shown.returncode:
        raise SystemExit(f"Pinned source is not available locally: {shown.stderr.strip()}")
    return shown.stdout


def literal(text, after, start):
    """The first plain Rust string following `after` that begins with `start`."""
    found = re.compile(f'"(\\s*{re.escape(start)}[^"]*)"').search(text, text.index(after))
    if not found:
        raise SystemExit(f"Pinned SQL moved: {after} / {start}")
    return found[1]


def replace_once(text, old, new):
    if text.count(old) != 1:
        raise SystemExit(f"Candidate no longer applies: {old}")
    return text.replace(old, new)


PROJECTS = source(HOST, "store/projects.rs")
SCHEMA_RS = source(HOST, "store/schema.rs")
WORKER = source(HOST, "projects/worker.rs")
COMMANDS = source(HOST, "projects/mod.rs")
ADMISSION = source(HOST, "optimization/admission.rs")
WORK_QUEUE = source(HOST, "optimization/work_queue.rs")
T222 = source(INSTRUCTIONS, "optimization/instruction_revision.rs")


def migrations():
    body = SCHEMA_RS[SCHEMA_RS.index("const MIGRATIONS"):SCHEMA_RS.index("\n];")]
    tokens = re.finditer(r'//[^\n]*|r#"(.*?)"#|"([^"]*)"', body, re.S)
    found = [t[1] or t[2] for t in tokens if t[1] or t[2]]
    if len(found) != 24:
        raise SystemExit(f"Expected 24 host migrations, found {len(found)}")
    return found


@cache
def migrated():
    """An empty host database after all migrations, as file contents."""
    db = sqlite3.connect(":memory:")
    for sql in [*migrations(), RECEIPT_INDEX]:
        db.executescript(sql)
    image = db.serialize()
    db.close()
    return image


def host_sql():
    names = {"CLOUD_OPEN": literal(PROJECTS, "const CLOUD_OPEN", "kind="),
             "ITEM_COLS": literal(PROJECTS, "const ITEM_COLS", "id,")}
    wanted = {
        "head": ("fn cloud_head(", "SELECT {ITEM_COLS}"),
        "enqueue": ("fn enqueue_codex_receipt(", "INSERT INTO thread_items"),
        "transition": ("fn cloud_transition(", "UPDATE thread_items"),
        "pause": ("fn pause_cloud_rows(", "UPDATE thread_items"),
        "claim": ("fn claim_run(", "UPDATE threads SET generation=generation+1"),
        "rebind": ("fn rebind_attempt(", "UPDATE optimization_dispatch"),
        "switch": ("fn set_thread_runner(", "UPDATE threads SET backend"),
    }
    sql = {}
    for name, where in wanted.items():
        sql[name] = literal(PROJECTS, *where)
        for key, value in names.items():
            sql[name] = sql[name].replace("{" + key + "}", value)
    sql["admit"] = literal(ADMISSION, "fn admit(", "INSERT INTO optimization_dispatch")
    sql["attempt"] = literal(ADMISSION, "fn observe(", "SELECT revision,attempt")
    return sql


SQL = host_sql()
OPT_IN = [
    literal(WORK_QUEUE, "pub fn init(", "CREATE TABLE IF NOT EXISTS optimization_work_queue"),
    literal(ADMISSION, "fn init(", "CREATE TABLE IF NOT EXISTS optimization_dispatch"),
]
RECEIPT_INDEX = re.search(
    r"CREATE UNIQUE INDEX IF NOT EXISTS delivery_receipt[^;]*;", SCHEMA_RS)[0]
# The columns hashed into a worker's input revision.
REVISION_COLUMNS = sorted(set(re.findall(
    r"\bt\.(\w+)", ADMISSION[ADMISSION.index("fn revision("):ADMISSION.index("fn enrolled(")])))


def t222_sql():
    return dict(re.findall(r'^const (\w+): &str = r#"(.*?)"#;', T222, re.S | re.M))


def candidate_sql():
    sql = t222_sql()
    sql["SCHEMA"] = replace_once(
        sql["SCHEMA"], "'delivered','not_delivered','retired')",
        "'delivered','not_delivered','acknowledged','retired')")
    sql["OBSERVE"] = replace_once(
        sql["OBSERVE"], "phase='uncertain' AND ?9 IN ('delivered','not_delivered')",
        "phase='uncertain' AND ?9 IN ('delivered','not_delivered','acknowledged')")
    return sql


class Refused(AssertionError):
    """The host or instruction store rejected a transition. An assertion
    failure, so broken SQL stays distinguishable as a test error."""


class Current:
    """The pinned host and T222 SQL, with one deliberately naive choice.

    Blocker 1 is a counterexample, not T222's design. target() passes the live
    threads.generation as T222's generation. T222 specifies the identity fixed at
    assignment and kept through every reconnect. The host does not keep that
    generation separately: reconnecting overwrites optimization_dispatch.generation.

    Blockers 2 and 3 do not depend on that choice. They follow from the pinned host
    statuses and T222 phases.
    """

    t222 = t222_sql()
    # Host status and T222 observation for each worker::CloudTurn outcome.
    outcomes = {
        "done": ("cloud_sent", "delivered"),
        "busy": ("cloud_retry", "not_delivered"),
        "busy_final": ("cloud_rejected", "not_delivered"),
        "spawn_failed": ("cloud_pending", "not_delivered"),
        "dropped": ("cloud_uncertain", "uncertain"),
    }

    def __init__(self, path):
        self.path = path
        Path(path).write_bytes(migrated())
        self.open()
        self.init()
        self.insert("accounts", id="a1", kind="codex", name="One", created_at=0)
        self.insert("accounts", id="a2", kind="codex", name="Two", created_at=0)
        self.insert("projects", id="p", name="Project", created_at=0)

    def init(self):
        for sql in [*OPT_IN, self.t222["SCHEMA"]]:
            self.db.executescript(sql)

    def open(self):
        self.db = sqlite3.connect(self.path, isolation_level=None)
        self.db.row_factory = sqlite3.Row
        self.db.execute("PRAGMA foreign_keys=ON")
        # Restarts here reopen the file. Power loss is not simulated.
        self.db.execute("PRAGMA synchronous=OFF")

    def close(self):
        self.db.close()

    def insert(self, table, **row):
        marks = ",".join("?" * len(row))
        self.db.execute(f"INSERT INTO {table}({','.join(row)}) VALUES({marks})", [*row.values()])

    @contextmanager
    def tx(self):
        self.db.execute("BEGIN IMMEDIATE")
        try:
            yield
        except BaseException:
            self.db.execute("ROLLBACK")
            raise
        self.db.execute("COMMIT")

    def one(self, sql, *args):
        rows = self.db.execute(sql, args).fetchall()
        return rows[0] if rows else None

    def must(self, what, changed):
        if changed != 1:
            raise Refused(what)

    def thread(self, worker):
        return self.one("SELECT * FROM threads WHERE id=?", worker)

    # --- worker registration ---

    def create(self, worker):
        self.insert("threads", id=worker, project_id="p", title="Work", task="Task",
                    backend="codex", account_id="a1", profile="edit_in_worktree",
                    status="queued", cloud=1, cloud_env="env", created_by="user")

    def start(self, worker, queued=True):
        """Launch through the durable queue, or directly without a dispatch row."""
        self.create(worker)
        if queued:
            revision = "ab" * 32
            definition = json.dumps({"owner": "a1", "input_revision": revision})
            self.insert("optimization_work_queue", project="p", id=worker,
                        definition=definition, generation=1, phase="running", starts=1)
            self.admit(worker, revision, 1)
        self.claim(worker)
        self.db.execute("UPDATE threads SET session_id=?, cloud_phase='sent', status='working' "
                        "WHERE id=?", (f"session-{worker}", worker))

    def admit(self, worker, revision, attempt):
        generation = self.thread(worker)["generation"] + 1
        self.must("dispatch claim", self.db.execute(
            SQL["admit"], (worker, "p", revision, attempt, generation, "a1")).rowcount)

    def claim(self, worker):
        t = self.thread(worker)
        self.must("runner claim", self.db.execute(
            SQL["claim"], (worker, t["account_id"], t["generation"])).rowcount)

    def reconnect(self, worker, rebind=True):
        """The queue-related writes of Store::begin_codex_run for a saved session."""
        with self.tx():
            before = self.thread(worker)
            self.claim(worker)
            generation = before["generation"] + 1
            if rebind:  # Store::handoffs, off while the heartbeat is disabled
                self.db.execute(SQL["rebind"], (
                    "p", worker, before["generation"], generation, before["account_id"]))
            self.pause(worker, generation)

    def switch_account(self, worker, account):
        self.db.execute(SQL["switch"], (worker, "codex", account, None, 0))

    def restart(self):
        """Reopen the file and run the sweep in Store::mark_threads_interrupted."""
        self.close()
        self.open()
        self.init()
        with self.tx():
            self.pause()

    def pause(self, worker=None, generation=None):
        for row in self.db.execute(SQL["pause"], (worker, generation)).fetchall():
            if row["status"] == "cloud_uncertain" and self.record(row["id"]):
                self.must("uncertain", self.observe(row["id"], "uncertain"))

    # --- instruction identity ---

    def target(self, worker):
        """The naive live-generation identity. T222 says not to do this."""
        t = self.thread(worker)
        row = self.one(SQL["attempt"], "p", worker, t["generation"])
        # notices::identity recomputes the revision when there is no dispatch.
        assignment = row["revision"] if row else json.dumps([t[c] for c in REVISION_COLUMNS])
        return ("p", worker, t["generation"], assignment)

    def enroll(self, worker):
        return self.target(worker)

    # --- both queues ---

    def record(self, item):
        return self.one("SELECT * FROM optimization_instructions WHERE item=?", item)

    def state(self, item):
        record = self.record(item)
        return (self.one("SELECT status FROM thread_items WHERE id=?", item)["status"],
                record and record["phase"])

    def host_head(self, worker):
        return self.one(SQL["head"], worker)

    def t222_head(self, worker):
        return self.one(self.t222["HEAD"], "p", worker)

    def identity(self, item):
        r = self.record(item)
        return (item, *(r[c] for c in ("project", "worker", "generation", "assignment",
                                       "supersession_key", "revision", "binding")))

    def message(self, worker, item, receipt=None):
        """Store::enqueue_codex_receipt. The whole queue entry for an unenrolled row."""
        t = self.thread(worker)
        data = json.dumps({"session": t["session_id"], "account": t["account_id"],
                           "env": t["cloud_env"]})
        rows = self.db.execute(SQL["enqueue"], (
            item, "Coordinator", item, data, worker, 0, t["generation"], t["session_id"],
            t["account_id"], t["cloud_env"], receipt)).fetchall()
        self.must("enqueue", len(rows))

    def publish(self, worker, item, key=None, revision=0, receipt=None):
        with self.tx():
            self.message(worker, item, receipt)
            target = self.enroll(worker)
            if target is None:
                raise Refused("no live identity")
            self.must("publish", self.db.execute(
                self.t222["INSERT"], (item, *target, key, revision, f"binding-{item}")).rowcount)
            retired = [r["item"] for r in self.db.execute(self.t222["RETIRED"], (item,))]
            for old in retired:
                # A retired row need not be the head, so cloud_transition
                # cannot close it. 'cloud_superseded' is a fixture placeholder.
                self.must("retire", self.db.execute(
                    "UPDATE thread_items SET status='cloud_superseded' WHERE id=? "
                    "AND status IN ('cloud_queued','cloud_pending')", (old,)).rowcount)
        return retired

    def transition(self, worker, item, before, after, generation=None):
        if generation is None:
            generation = self.thread(worker)["generation"]
        rows = self.db.execute(SQL["transition"],
                               (after, item, worker, before, generation)).fetchall()
        self.must(f"host {before} -> {after}", len(rows))

    def observe(self, item, evidence):
        return self.db.execute(self.t222["OBSERVE"], (*self.identity(item), evidence)).rowcount

    def send(self, worker):
        """worker::run_cloud offers only the host head. Returns the item sent."""
        head = self.host_head(worker)
        if head is None or head["status"] not in ("cloud_queued", "cloud_retry"):
            return None
        item = head["id"]
        try:
            with self.tx():
                self.transition(worker, item, head["status"], "cloud_sending")
                if self.record(item):
                    identity = self.identity(item)
                    if self.target(worker) != identity[1:5]:
                        raise Refused("another assignment")
                    self.must("send right", self.db.execute(
                        self.t222["BEGIN_SEND"], identity).rowcount)
        except Refused:
            return None
        return item

    def finish(self, worker, item, outcome):
        """Record a CloudTurn outcome in both queues."""
        enrolled = self.record(item)
        status, phase = (self.outcomes if enrolled else Current.outcomes)[outcome]
        with self.tx():
            self.transition(worker, item, "cloud_sending", status)
            if enrolled:
                self.must(phase, self.observe(item, phase))
            # Everything except success and a scheduled retry stops draining.
            if status not in ("cloud_sent", "cloud_retry"):
                self.pause(worker, self.thread(worker)["generation"])

    def recover(self, worker, item):
        """projects::recover_cloud, the owner's only button for a held row."""
        status = self.state(item)[0]
        after = {"cloud_uncertain": "cloud_acknowledged", "cloud_pending": "cloud_queued",
                 "cloud_rejected": "cloud_queued"}.get(status)
        if after is None:
            raise Refused("This message cannot be recovered")
        with self.tx():
            self.transition(worker, item, status, after)
            self.recovered(item, after)

    def recovered(self, item, after):
        pass

    def next(self, worker):
        """Send the next message, with the owner's help if the queue is paused."""
        head = self.host_head(worker)
        if head is not None and head["status"] in ("cloud_pending", "cloud_rejected"):
            try:
                self.recover(worker, head["id"])
            except Refused:
                return None
        return self.send(worker)

    def requirements(self, worker):
        """instruction_revision::requirements over the live assignment."""
        target = self.target(worker)
        rows = self.db.execute(self.t222["LATEST"], target).fetchall() if target else []
        if not rows or any(r["phase"] != "delivered" for r in rows):
            raise Refused("requirements")
        return [r["item"] for r in rows]


class Candidate(Current):
    """The compatible transitions. README.md states them as rules."""

    t222 = candidate_sql()
    outcomes = {
        **Current.outcomes,
        "busy": ("cloud_not_delivered", "not_delivered"),
        "busy_final": ("cloud_not_delivered", "not_delivered"),
        "spawn_failed": ("cloud_not_delivered", "not_delivered"),
    }

    DIRECT = """CREATE TABLE IF NOT EXISTS optimization_direct_identity (
        worker TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
        project TEXT NOT NULL, account TEXT NOT NULL, assignment TEXT NOT NULL UNIQUE
    ) STRICT;"""
    # The dispatch attempt fills T222's generation column. It is fixed for the
    # assignment. optimization_dispatch.generation is never consulted.
    LIVE = """
        SELECT d.attempt generation, d.revision assignment
        FROM optimization_dispatch d
        JOIN threads t ON t.id=d.id AND t.project_id=d.project
        JOIN optimization_work_queue q
          ON q.project=d.project AND q.id=d.id AND q.generation=d.attempt
        WHERE d.project=?1 AND d.id=?2
          AND json_extract(q.definition,'$.owner')=t.account_id
          AND json_extract(q.definition,'$.input_revision')=d.revision
        UNION ALL
        SELECT 0, i.assignment FROM optimization_direct_identity i
        JOIN threads t ON t.id=i.worker AND t.project_id=i.project AND t.account_id=i.account
        WHERE i.project=?1 AND i.worker=?2
          AND NOT EXISTS (SELECT 1 FROM optimization_dispatch WHERE id=i.worker)"""
    ENROLL_DIRECT = """
        INSERT INTO optimization_direct_identity(worker,project,account,assignment)
        SELECT id, project_id, account_id, 'direct:' || lower(hex(randomblob(16)))
        FROM threads WHERE id=? AND generation>0
          AND NOT EXISTS (SELECT 1 FROM optimization_dispatch d WHERE d.id=threads.id)
        ON CONFLICT(worker) DO NOTHING"""

    def init(self):
        super().init()
        self.db.executescript(self.DIRECT)

    def target(self, worker):
        row = self.one(self.LIVE, "p", worker)
        return row and ("p", worker, row["generation"], row["assignment"])

    def enroll(self, worker):
        self.db.execute(self.ENROLL_DIRECT, (worker,))
        return self.target(worker)

    def recovered(self, item, after):
        record = self.record(item)
        if not record:
            return
        if after == "cloud_acknowledged":
            self.must("acknowledge", self.observe(item, "acknowledged"))
        elif record["phase"] != "unsent":
            raise Refused("Only an unsent message can be queued again")


class RetainedIdentity(Candidate):
    """Assignment-time identity with the pinned statuses and phases. Separates
    blockers 2 and 3 from the naive identity that Current uses for blocker 1."""

    t222 = Current.t222
    outcomes = Current.outcomes
    recovered = Current.recovered
