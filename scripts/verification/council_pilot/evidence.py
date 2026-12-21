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
``expected`` has exactly these fields:

    recipe, revision, tree, toolchain, environment, policy,
    producer, reviewer, run_id, command

- ``recipe``, ``revision``, ``tree``, ``environment``, ``policy``,
  ``producer``, ``reviewer`` and ``run_id`` are identifiers: a ``str`` of 1 to
  ``MAX_TOKEN`` printable ASCII characters with no whitespace, that is not a
  placeholder such as ``unknown``, ``none`` or ``n/a`` and not all zeros.
  ``revision`` is the evidence source: the revision of the code that produced
  the evidence.
- ``toolchain`` is the tool's version output, which may span lines
  (``rustc -vV``): a ``str`` of at most ``MAX_TOOLCHAIN`` characters that is
  printable apart from newlines and is not blank. No line of it may be a
  placeholder or read like a failed probe (``rustc unavailable``,
  ``node: command not found``, ``error: ...``): a toolchain that could not be
  identified is unknown, and unknown is never reusable.
- ``command`` is an argument list, never a shell string: a ``list`` of 1 to
  ``MAX_ARGS`` ``str``, each printable (no NUL, newline or other control
  character), not blank and at most ``MAX_ARG`` characters. The first, the
  program to run, may not be a placeholder (same list, case and surrounding
  whitespace ignored, all zeros included); later arguments may be, as in
  ``["cargo", "test", "unknown"]``.

``record`` has the same fields plus ``status`` (must be ``"pass"``),
``completed_ms`` and ``expires_ms`` (``int`` milliseconds since the Unix
epoch).

These rules hold for each argument on its own, so two inputs that agree on a
malformed value are refused like any other. Anything else is refused too: a
missing or extra field, another type (subclasses and ``bool`` included), any
difference in a binding, the same producer and reviewer, a record completed
after ``now_ms``, one at or past its expiry, an expiry not after completion,
or a clock outside ``1..MAX_MS``.

How this relates to Council's own code
--------------------------------------
Nothing below is imported, read or converted. The pilot only follows the
same rules where they overlap.

``src-tauri/src/verify`` (the ``verify`` tool) keys a run by key version,
platform, project, git tree id, folder, argument list and toolchain version
output, and reuses only a ``passed`` run whose tree did not change while it
ran. When it cannot run the version probe it keys the run by the marker
``<program> unavailable`` and may still reuse it; the pilot refuses that
marker. The pilot keeps ``tree``, ``toolchain`` and ``command``; ``environment``
and ``recipe`` stand for platform, project and folder. A ``verify`` row has
``state: "passed"``, a joined command string and no producer, reviewer or
expiry, so one passed in unchanged is refused.

``src-tauri/src/optimization/evidence.rs`` (observation-only verification v1)
has the same trust boundary: ``Trust`` is caller-only and is never filled from
submitted JSON, the caller supplies the ``Attestation`` (``executor``,
``run_id``) and a separate ``Approval``, and a result needs
``completed_at < valid_until``. Its identifiers allow no whitespace or control
characters (``nonempty``, ``text``), and ``unknown`` is an outcome that is
never reused. The pilot's identifier rule and placeholder list follow from
that. It differs in that the six ``Inputs`` there (``source_tree``,
``dependencies``, ``environment``, ``toolchain``, ``flags``, ``recipe``) are
``sha256:`` digests, while the pilot's are opaque identifiers plus raw
toolchain text and an argument list; ``dependencies`` and ``flags`` have no
pilot field. The pilot's ``producer`` is that module's ``executor``. Its
outcome word is ``passed``; the pilot's is ``pass``.

``src-tauri/src/optimization/eligibility.rs`` defines independence properly:
an ``Actor`` is a principal, account, thread, session, generation and
provider, and a reviewer must differ from the worker in all of principal,
account, thread and session, must not be an executor, and may have to come
from another provider; the approving principal is someone else again. The
pilot has one string per party, so its check (different names, ignoring case)
is necessary and nowhere near sufficient: the caller must establish
independence at that module's level before calling. The identifier rule here
is that module's ``token`` (1 to 256 graphic ASCII bytes), all-zero revisions
are refused as its ``hex`` does, and the time window is its
``Record::current``: ``completed <= now < expires``.
"""

BINDINGS = ("recipe", "revision", "tree", "toolchain", "environment", "policy", "producer", "reviewer", "run_id")
TOKENS = tuple(k for k in BINDINGS if k != "toolchain")
EXPECTED_FIELDS = frozenset(BINDINGS + ("command",))
RECORD_FIELDS = EXPECTED_FIELDS | {"status", "completed_ms", "expires_ms"}

# 9999-12-31T23:59:59.999Z. A clock beyond this is not a clock.
MAX_MS = 253_402_300_799_999
MAX_TOKEN = 256
MAX_TOOLCHAIN = 4096
MAX_ARGS = 256
MAX_ARG = 4096

# Words that say a value was never established.
PLACEHOLDERS = frozenset((
    "unknown", "none", "null", "nil", "undefined", "unset", "unspecified", "missing", "default", "any",
    "n/a", "na", "tbd", "todo", "placeholder", "unavailable", "-", "?", "*",
))

# How a failed version probe reads. Council's verify tool writes "<program> unavailable" when it
# cannot run the probe (src-tauri/src/verify/mod.rs, fn toolchain); the others are what a shell,
# rustup or the tool itself prints instead of a version.
FAILED_PROBE_ENDINGS = ("unavailable", "not found", "no such file or directory", "not installed")
FAILED_PROBE_STARTS = ("error", "fatal")


def _placeholder(value: str) -> bool:
    word = value.strip().casefold()
    return word in PLACEHOLDERS or (word != "" and word.strip("0") == "")


def _failed_probe(line: str) -> bool:
    words = line.strip().casefold()
    return words.endswith(FAILED_PROBE_ENDINGS) or words.startswith(FAILED_PROBE_STARTS)


def _token(value) -> bool:
    return (
        type(value) is str
        and 0 < len(value) <= MAX_TOKEN
        and all("!" <= c <= "~" for c in value)
        and not _placeholder(value)
    )


def _toolchain(value) -> bool:
    return (
        type(value) is str
        and len(value) <= MAX_TOOLCHAIN
        and value.strip() != ""
        and value.replace("\n", "").isprintable()
        and not any(_placeholder(line) or _failed_probe(line) for line in value.split("\n"))
    )


def _arg(value) -> bool:
    return type(value) is str and len(value) <= MAX_ARG and value.strip() != "" and value.isprintable()


def _time(value) -> bool:
    return type(value) is int and 0 < value <= MAX_MS


def _argv(value) -> bool:
    return (
        type(value) is list
        and 0 < len(value) <= MAX_ARGS
        and all(_arg(a) for a in value)
        and not _placeholder(value[0])
    )


def _well_formed(fields, wanted) -> bool:
    """Exactly the wanted keys, each binding valid on its own."""
    if type(fields) is not dict or len(fields) != len(wanted):
        return False
    if not all(type(k) is str and k in wanted for k in fields):
        return False
    return all(_token(fields[k]) for k in TOKENS) and _toolchain(fields["toolchain"]) and _argv(fields["command"])


def _same_party(a: str, b: str) -> bool:
    return a.casefold() == b.casefold()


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
