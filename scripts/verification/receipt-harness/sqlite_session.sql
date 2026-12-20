-- These objects last for one open connection. Neither database is initialized here.
PRAGMA main.synchronous=FULL;
PRAGMA book.synchronous=FULL;

-- The independent registry retains a complete synthetic copy for comparison.
-- A missing row is only meaningful after checking the entire namespace.
CREATE TEMP VIEW verified AS
SELECT r.scope, r.epoch, r.revision, j.epoch AS journal_epoch,
       j.revision AS journal_revision, r.disabled, r.uncertain, r.delivery,
       EXISTS (SELECT 1 FROM pending WHERE scope=r.scope) AS queued
FROM registry r JOIN book.journal j ON j.scope=r.scope
WHERE r.epoch=j.epoch AND r.revision=j.revision AND r.disabled=j.disabled
AND NOT EXISTS (
    SELECT target, state FROM sealed WHERE scope=r.scope
    EXCEPT SELECT target, state FROM book.history WHERE scope=r.scope
)
AND NOT EXISTS (
    SELECT target, state FROM book.history WHERE scope=r.scope
    EXCEPT SELECT target, state FROM sealed WHERE scope=r.scope
);

-- Only the T225 callback selects the next state in the Rust fixture.
CREATE TEMP TABLE publish (
    scope TEXT, target TEXT, epoch INTEGER, revision INTEGER,
    state TEXT NOT NULL CHECK(state IN ('predicted','failed','disabled')),
    failure INTEGER NOT NULL CHECK(failure IN (0,1))
) STRICT;
CREATE TEMP TRIGGER commit_transition AFTER INSERT ON publish BEGIN
    SELECT CASE WHEN NOT EXISTS (
        SELECT 1 FROM verified
        WHERE scope=NEW.scope AND epoch=NEW.epoch AND revision=NEW.revision
          AND uncertain=0 AND (disabled=0 OR NEW.state='disabled')
          AND ((NEW.failure=0 AND queued=0) OR (NEW.failure=1 AND EXISTS (
              SELECT 1 FROM pending WHERE scope=NEW.scope AND target=NEW.target
          )))
    ) THEN RAISE(ABORT, 'unverified transition') END;
    UPDATE registry SET revision=revision+1, uncertain=1,
        delivery=CASE WHEN NEW.failure=1 THEN NEW.target END, disabled=(NEW.state='disabled')
        WHERE scope=NEW.scope;
    UPDATE journal SET revision=revision+1, disabled=(NEW.state='disabled')
        WHERE scope=NEW.scope;
    INSERT INTO sealed SELECT NEW.scope, NEW.target, NEW.state WHERE NEW.state!='disabled'
        ON CONFLICT(scope,target) DO UPDATE SET state=excluded.state;
    INSERT INTO history SELECT NEW.scope, NEW.target, NEW.state WHERE NEW.state!='disabled'
        ON CONFLICT(scope,target) DO UPDATE SET state=excluded.state;
END;

-- Acknowledgement is a second transaction after reopening both files.
-- Reconciliation alone must never dequeue an undelivered failure.
CREATE TEMP TABLE acknowledge (
    scope TEXT, epoch INTEGER, revision INTEGER, delivered TEXT
) STRICT;
CREATE TEMP TRIGGER confirm_commit AFTER INSERT ON acknowledge BEGIN
    SELECT CASE WHEN NOT EXISTS (
        SELECT 1 FROM verified WHERE scope=NEW.scope AND epoch=NEW.epoch
          AND revision=NEW.revision AND uncertain=1
          AND (NEW.delivered IS NULL OR delivery=NEW.delivered)
    ) THEN RAISE(ABORT, 'unverified acknowledgement') END;
    UPDATE registry SET uncertain=0, delivery=NULL WHERE scope=NEW.scope;
    DELETE FROM pending WHERE scope=NEW.scope AND target=NEW.delivered;
END;
