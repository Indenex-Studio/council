"""Exercise the fixture's SQLite transactions without simulating Rust eligibility."""
from contextlib import contextmanager
import os
from pathlib import Path
import shutil
import sqlite3
import tempfile
import unittest

import run

SCHEMA = (run.HERE / "sqlite_schema.sql").read_text()
SESSION = (run.HERE / "sqlite_session.sql").read_text()
PUBLISH = "INSERT INTO publish VALUES (?, ?, ?, ?, ?, ?)"
ACK = "INSERT INTO acknowledge VALUES (?, ?, ?, ?)"


class ReopenTests(unittest.TestCase):
    def setUp(self):
        scratch = run.SCRATCH if run.SCRATCH.is_dir() else "/dev/shm"
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=scratch)))
        self.registry = self.root / "registry.db"
        self.journal = self.root / "journal.db"
        with self.open(create=True) as db:
            for scope in ("local", "other"):
                db.execute("INSERT INTO registry(scope,epoch,revision) VALUES (?,17,1)", (scope,))
                db.execute("INSERT INTO book.journal(scope,epoch,revision) VALUES (?,17,1)", (scope,))

    @contextmanager
    def open(self, *, create=False):
        mode = "?mode=rwc" if create else "?mode=rw"
        db = sqlite3.connect(self.registry.as_uri() + mode, uri=True, timeout=1, isolation_level=None)
        try:
            db.execute("ATTACH DATABASE ? AS book", (self.journal.as_uri() + mode,))
            if create:
                db.executescript(SCHEMA)
            db.executescript(SESSION)
            for schema in ("main", "book"):
                self.assertEqual(db.execute(f"PRAGMA {schema}.journal_mode").fetchone(), ("delete",))
                self.assertEqual(db.execute(f"PRAGMA {schema}.synchronous").fetchone(), (2,))
            yield db
        finally:
            db.close()

    def crash(self, commit):
        # No inherited connection. Exit while the two attached files are still open.
        pid = os.fork()
        if not pid:
            try:
                with self.open() as db:
                    db.execute("BEGIN IMMEDIATE")
                    db.execute(PUBLISH, ("local", "head", 17, 1, "predicted", 0))
                    if commit:
                        db.execute("COMMIT")
                    os._exit(73)
            except BaseException:
                os._exit(74)
        self.assertEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), 73)

    def test_before_commit_rolls_back(self):
        self.crash(False)
        with self.open() as db:
            self.assertEqual(db.execute("SELECT revision, uncertain FROM verified WHERE scope='local'")
                             .fetchone(), (1, 0))
            self.assertEqual(db.execute("SELECT count(*) FROM book.history").fetchone(), (0,))

    def test_after_commit_requires_exact_reconciliation(self):
        self.crash(True)
        with self.open() as db:
            self.assertEqual(db.execute("SELECT revision, uncertain FROM verified WHERE scope='local'")
                             .fetchone(), (2, 1))
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute(PUBLISH, ("local", "head", 17, 2, "predicted", 0))
            for bad in [("local", 17, 1), ("local", 18, 2), ("other", 17, 2)]:
                with self.assertRaises(sqlite3.IntegrityError):
                    db.execute(ACK, (*bad, None))
            db.execute(ACK, ("local", 17, 2, None))
        with self.open() as db:
            db.execute(PUBLISH, ("local", "head", 17, 2, "predicted", 0))
        with self.open() as db:
            db.execute(ACK, ("local", 17, 3, None))
            self.assertEqual(db.execute("SELECT revision, uncertain FROM verified WHERE scope='local'")
                             .fetchone(), (3, 0))

    def test_failed_revocation_and_redelivery(self):
        with self.open() as db:
            db.execute(PUBLISH, ("local", "head", 17, 1, "predicted", 0))
            db.execute(ACK, ("local", 17, 2, None))
            db.execute("INSERT INTO pending VALUES ('local','head')")
            db.execute("""CREATE TEMP TRIGGER fault BEFORE UPDATE ON book.journal
                           BEGIN SELECT RAISE(ABORT,'fixture fault'); END""")
            with self.assertRaisesRegex(sqlite3.IntegrityError, "fixture fault"):
                db.execute(PUBLISH, ("local", "head", 17, 2, "disabled", 1))
        with self.open() as db:
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute(PUBLISH, ("local", "next", 17, 2, "predicted", 0))
            db.execute(PUBLISH, ("other", "head", 17, 1, "predicted", 0))
            db.execute(PUBLISH, ("local", "head", 17, 2, "disabled", 1))
        with self.open() as db:
            # Reconciliation after a lost failure ack leaves delivery pending.
            db.execute(ACK, ("local", 17, 3, None))
            self.assertEqual(db.execute("SELECT disabled, queued FROM verified WHERE scope='local'")
                             .fetchone(), (1, 1))
            db.execute(PUBLISH, ("local", "head", 17, 3, "disabled", 1))
            db.execute(ACK, ("local", 17, 4, "head"))
        with self.open() as db:
            self.assertEqual(db.execute("SELECT disabled, queued FROM verified WHERE scope='local'")
                             .fetchone(), (1, 0))
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute(PUBLISH, ("local", "head", 17, 4, "predicted", 0))

    def test_missing_rewound_and_restored_journal(self):
        backup = self.root / "old.db"
        actual = self.root / "saved.db"
        shutil.copyfile(self.journal, backup)
        with self.open() as db:
            db.execute(PUBLISH, ("local", "head", 17, 1, "predicted", 0))
        self.journal.rename(actual)
        with self.assertRaises(sqlite3.OperationalError), self.open():
            self.fail("journal unexpectedly recreated")
        self.assertFalse(self.journal.exists())
        backup.rename(self.journal)
        with self.open() as db, self.assertRaises(sqlite3.IntegrityError):
            db.execute(ACK, ("local", 17, 2, None))
        actual.replace(self.journal)
        with self.open() as db:
            db.execute(ACK, ("local", 17, 2, None))

    def test_matching_counters_cannot_hide_cross_scope_replay(self):
        with self.open() as db:
            for scope in ("local", "other"):
                db.execute(PUBLISH, (scope, scope + "-head", 17, 1, "predicted", 0))
                db.execute(ACK, (scope, 17, 2, None))
            db.execute("UPDATE book.history SET target='other-head' WHERE scope='local'")
        with self.open() as db:
            self.assertEqual(db.execute("SELECT scope FROM verified").fetchall(), [("other",)])
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute(PUBLISH, ("local", "local-head", 17, 2, "predicted", 0))


if __name__ == "__main__":
    unittest.main()
