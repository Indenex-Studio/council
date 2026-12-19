CREATE TABLE unattended (
    id TEXT PRIMARY KEY,
    starts INTEGER NOT NULL,
    ends INTEGER NOT NULL CHECK (ends > starts),
    cancelled INTEGER,
    report TEXT
);
CREATE UNIQUE INDEX unattended_pending ON unattended((1))
    WHERE cancelled IS NULL AND report IS NULL;
CREATE TABLE unattended_findings (
    window_id TEXT NOT NULL REFERENCES unattended(id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL,
    reason TEXT NOT NULL,
    detail TEXT NOT NULL,
    PRIMARY KEY(window_id, thread_id, reason)
);
