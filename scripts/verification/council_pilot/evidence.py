"""Pilot check: may a trusted, in-memory verification record be reused?

Opt-in and observation-only. Nothing in Council calls this module. It grants
no approval, skips no check and changes no CI behaviour. It reads no file,
environment variable, clock or network, and it imports nothing.

``reusable(expected, record, now_ms)`` answers one question and never raises:
does ``record`` bind exactly the run the caller expects, and is it fresh?

Trust comes from the caller, never from the data
------------------------------------------------
Both arguments must be established by the host outside the checkout that is
being verified. This function cannot authenticate anything. A record that a
worker wrote about itself, a file in the worktree, or a value copied from the
record into ``expected`` proves nothing, however well formed it is. In
particular the caller must establish ``producer`` and ``reviewer`` on its own,
from separate sources. The function only checks that they differ.

Fields
------
``expected`` has exactly these fields, each a nonempty ``str`` except
``command``, which is a nonempty ``list`` of nonempty ``str`` (an argument
list, never a shell string):

    recipe, revision, tree, toolchain, environment, policy,
    producer, reviewer, run_id, command

``revision`` is the evidence source: the revision of the code that produced
the evidence. ``record`` has the same fields plus ``status`` (must be
``"pass"``), ``completed_ms`` and ``expires_ms`` (``int`` milliseconds since
the Unix epoch).

Anything else is refused: a missing or extra field, another type (subclasses
and ``bool`` included), any difference in a binding, the same producer and
reviewer, a record completed after ``now_ms``, one at or past its expiry, an
expiry not after completion, or a clock outside ``1..MAX_MS``.

How this relates to Council's evaluator (``src-tauri/src/verify``)
------------------------------------------------------------------
Council keys a run by key version, platform, project, git tree id, folder,
argument list and toolchain version output, and reuses only a ``passed`` run
whose tree did not change while it ran. This pilot keeps those bindings
(``tree``, ``toolchain``, ``command``; ``environment`` and ``recipe`` stand
for platform, project and folder) and adds what Council's records do not
carry: an evidence revision, a policy, a producer and a distinct reviewer,
and an expiry. It does not read or convert Council's records: its ``state``
is ``"passed"`` and its command is a joined string, so a Council row passed
in unchanged is refused.
"""

BINDINGS = ("recipe", "revision", "tree", "toolchain", "environment", "policy", "producer", "reviewer", "run_id")
EXPECTED_FIELDS = frozenset(BINDINGS + ("command",))
RECORD_FIELDS = EXPECTED_FIELDS | {"status", "completed_ms", "expires_ms"}

# 9999-12-31T23:59:59.999Z. A clock beyond this is not a clock.
MAX_MS = 253_402_300_799_999


def _text(value) -> bool:
    return type(value) is str and value != ""


def _time(value) -> bool:
    return type(value) is int and 0 < value <= MAX_MS


def _argv(value) -> bool:
    return type(value) is list and len(value) > 0 and all(_text(a) for a in value)


def _well_formed(fields, wanted) -> bool:
    """Exactly the wanted keys, with every binding a nonempty string and an argument list."""
    if type(fields) is not dict or len(fields) != len(wanted):
        return False
    if not all(type(k) is str and k in wanted for k in fields):
        return False
    return all(_text(fields[k]) for k in BINDINGS) and _argv(fields["command"])


def _same_party(a: str, b: str) -> bool:
    return a.strip().casefold() == b.strip().casefold()


def reusable(expected: dict, record: dict | None, now_ms: int) -> bool:
    """True only when ``record`` is a fresh pass for exactly ``expected``.

    Fails closed (returns False) on anything malformed, unknown, missing,
    extra, mismatched, stale, from the future, or self-approved. See the
    module docstring for what the caller must establish first.
    """
    if not _time(now_ms):
        return False
    if not _well_formed(expected, EXPECTED_FIELDS) or not _well_formed(record, RECORD_FIELDS):
        return False
    if _same_party(expected["producer"], expected["reviewer"]):
        return False
    if any(record[k] != expected[k] for k in BINDINGS):
        return False
    if record["command"] != expected["command"]:
        return False
    if type(record["status"]) is not str or record["status"] != "pass":
        return False
    completed, expires = record["completed_ms"], record["expires_ms"]
    if not _time(completed) or not _time(expires):
        return False
    return completed <= now_ms < expires and completed < expires
