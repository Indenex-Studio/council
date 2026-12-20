-- Explicit enrollment only. The registry is outside the replaceable journal.
CREATE TABLE registry (
    scope TEXT PRIMARY KEY, epoch INTEGER NOT NULL CHECK(epoch > 0),
    revision INTEGER NOT NULL CHECK(revision > 0),
    disabled INTEGER NOT NULL DEFAULT 0 CHECK(disabled IN (0,1)),
    delivery TEXT,
    uncertain INTEGER NOT NULL DEFAULT 0 CHECK(uncertain IN (0,1))
) STRICT;
CREATE TABLE sealed (
    scope TEXT, target TEXT, state TEXT NOT NULL CHECK(state IN ('predicted','failed')),
    PRIMARY KEY(scope, target)
) STRICT;
CREATE TABLE pending (
    scope TEXT, target TEXT, PRIMARY KEY(scope, target)
) STRICT;
CREATE TABLE book.journal (
    scope TEXT PRIMARY KEY, epoch INTEGER NOT NULL CHECK(epoch > 0),
    revision INTEGER NOT NULL CHECK(revision > 0),
    disabled INTEGER NOT NULL DEFAULT 0 CHECK(disabled IN (0,1))
) STRICT;
CREATE TABLE book.history (
    scope TEXT, target TEXT, state TEXT NOT NULL CHECK(state IN ('predicted','failed')),
    PRIMARY KEY(scope, target)
) STRICT;
