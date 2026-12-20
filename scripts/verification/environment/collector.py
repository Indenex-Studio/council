"""Opt-in local tool observations. This module has no command or transport interface."""
from contextlib import contextmanager
from dataclasses import asdict, dataclass
import errno
import hashlib
import json
import os
from pathlib import Path
import stat
import time

if __package__:
    from .preflight import HEX, LABEL, MIB, ROOT, fingerprint, identity, matches
    from .suitability import TOOL_NAMES
else:
    from preflight import HEX, LABEL, MIB, ROOT, fingerprint, identity, matches
    from suitability import TOOL_NAMES


MAX_TOOL = 256 * MIB
MAX_TOTAL = 512 * MIB
MAX_SECONDS = 10


@dataclass(frozen=True)
class Scope:
    kind: str
    project: str
    runner: str
    trust_domain: str
    target: str
    policy_sha256: str
    request_id: str


@dataclass(frozen=True)
class ToolPin:
    """Host-only. The host retains a descriptor for the enrolled parent directory."""
    path: Path
    parent_fd: int
    sha256: str


@dataclass(frozen=True)
class Approval:
    """One trusted host decision, never parsed from a worker request."""
    scope: Scope
    valid_from: int
    expires_at: int
    tools: dict[str, ToolPin]


def _valid_pin(name, pin):
    if not (type(pin) is ToolPin and isinstance(pin.path, Path)
            and type(pin.parent_fd) is int and 0 <= pin.parent_fd < 2**31
            and matches(HEX, pin.sha256)):
        return False
    path = pin.path
    return (path.anchor == "/" and 3 <= len(path.parts) <= 32
            and len(str(path)) <= 4096 and path.name == name
            and not path.is_relative_to(ROOT)
            and all(not p.startswith(".") and "\0" not in p for p in path.parts[1:]))


def _approved(scope, approval):
    if not (type(scope) is Scope and type(approval) is Approval
            and type(approval.scope) is Scope and scope == approval.scope
            and isinstance(scope.kind, str) and scope.kind in TOOL_NAMES
            and all(matches(LABEL, x) for x in (scope.project, scope.runner, scope.trust_domain,
                                                scope.target, scope.request_id))
            and matches(HEX, scope.policy_sha256)
            and type(approval.valid_from) is int and type(approval.expires_at) is int
            and 0 <= approval.valid_from < approval.expires_at < 2**63
            and type(approval.tools) is dict and len(approval.tools) == len(TOOL_NAMES[scope.kind])):
        return None
    pins = approval.tools.copy()
    if pins.keys() != TOOL_NAMES[scope.kind]:
        return None
    return pins if all(_valid_pin(k, p) for k, p in pins.items()) else None


class _Unavailable(Exception):
    pass


@contextmanager
def _parent(pin):
    # A missing ancestor is never evidence of a missing tool. Rewalk the
    # complete path and compare with the independently held directory handle.
    enrolled = os.fstat(pin.parent_fd)
    if not stat.S_ISDIR(enrolled.st_mode):
        raise _Unavailable("unknown")
    flags = os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW
    fd = os.open("/", flags)
    try:
        for part in pin.path.parts[1:-1]:
            child = os.open(part, flags, dir_fd=fd)
            os.close(fd)
            fd = child
        info = os.fstat(fd)
        if not os.path.samestat(info, enrolled):
            raise _Unavailable("changed")
        if info.st_mode & 0o022:
            raise _Unavailable("unknown")
        yield fd, identity(info)
    finally:
        os.close(fd)


def _snapshot(pin):
    with _parent(pin) as (parent, directory):
        try:
            leaf = os.stat(pin.path.name, dir_fd=parent, follow_symlinks=False)
        except FileNotFoundError:
            return directory, None
        return directory, leaf


def _read(pin, before, deadline):
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    with _parent(pin) as (parent, directory):
        if directory != before[0]:
            raise _Unavailable("changed")
        try:
            fd = os.open(pin.path.name, flags, dir_fd=parent)
        except OSError as error:
            if error.errno in (errno.ENOENT, errno.ELOOP):
                raise _Unavailable("changed") from None
            raise
    try:
        expected = identity(before[1])
        if identity(os.fstat(fd)) != expected:
            raise _Unavailable("changed")
        digest = hashlib.sha256()
        remaining = before[1].st_size
        while remaining:
            if time.monotonic() >= deadline:
                raise TimeoutError
            chunk = os.read(fd, min(remaining, MIB))
            if not chunk:
                raise _Unavailable("changed")
            digest.update(chunk)
            remaining -= len(chunk)
        if identity(os.fstat(fd)) != expected or digest.hexdigest() != pin.sha256:
            raise _Unavailable("changed")
        return {"state": "present", "sha256": digest.hexdigest()}
    finally:
        os.close(fd)


def _failure(error):
    if isinstance(error, _Unavailable):
        return {"state": str(error)}
    return {"state": "inaccessible" if isinstance(error, PermissionError) else "unknown"}


def _observe(pin, budget, deadline):
    try:
        before = _snapshot(pin)
        info = before[1]
        if info is None:
            result = {"state": "absent"}
        else:
            if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_mode & 0o222
                    or not info.st_mode & 0o111 or not 0 < info.st_size <= min(MAX_TOOL, budget)):
                raise _Unavailable("unknown")
            if not info.st_mode & 0o444:
                raise _Unavailable("inaccessible")
            budget -= info.st_size
            result = _read(pin, before, deadline)
        return result, budget, before
    except (_Unavailable, OSError, ValueError) as error:
        return _failure(error), budget, None


def _recheck(pin, before, observation):
    # fstat alone cannot see a rename over an open file. Recheck even a
    # negative lookup after the entire collection has finished reading.
    try:
        info = before[1]
        directory, current = _snapshot(pin)
        if (before[0] != directory or (info is None) != (current is None)
                or (info is not None and identity(info) != identity(current))):
            raise _Unavailable("changed")
        return observation
    except (_Unavailable, OSError, ValueError) as error:
        return _failure(error)


def _now(clock):
    try:
        value = clock()
    except Exception:
        return None
    if type(value) in (int, float) and 0 <= value < 2**63:
        return value
    return None


def _encode(report):
    return json.dumps(report, sort_keys=True, separators=(",", ":")).encode()


def collect(scope, *, approval=None, clock=time.time):
    """Return unsigned, partial observations as bytes. No host grant means no IO."""
    pins = _approved(scope, approval)
    if pins is None:
        return _encode({"status": "unknown", "reason": "not_approved"})
    started = _now(clock)
    if (started is None or not approval.valid_from <= started < approval.expires_at
            or pins != approval.tools):
        return _encode({"status": "unknown", "reason": "not_current"})
    deadline = time.monotonic() + MAX_SECONDS
    observations = {}
    snapshots = {}
    budget = MAX_TOTAL
    for name in sorted(pins):
        if pins != approval.tools:
            return _encode({"status": "unknown", "reason": "not_current"})
        if time.monotonic() >= deadline:
            return _encode({"status": "unknown", "reason": "timeout"})
        observations[name], budget, snapshots[name] = _observe(pins[name], budget, deadline)
    for name, before in snapshots.items():
        if time.monotonic() >= deadline:
            return _encode({"status": "unknown", "reason": "timeout"})
        if before is not None:
            observations[name] = _recheck(pins[name], before, observations[name])
    if time.monotonic() >= deadline:
        return _encode({"status": "unknown", "reason": "timeout"})
    finished = _now(clock)
    if finished is None or not started <= finished < approval.expires_at or pins != approval.tools:
        return _encode({"status": "unknown", "reason": "not_current"})
    return _encode({"scope_sha256": fingerprint(b"council/tool-observations/v1", asdict(scope)),
                    "observed_at": int(started), "tools": observations})
