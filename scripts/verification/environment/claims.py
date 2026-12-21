"""Bounded duplicate suppression for trusted, forked Linux preflight processes."""
from contextlib import contextmanager
from dataclasses import asdict, dataclass
import fcntl
import os
import struct
import threading
import time
from types import MappingProxyType

if __package__:
    from . import preflight
else:
    import preflight


MAX_ATTEMPTS = preflight.MAX_REQUESTS
MAX_MS = 30_000
_NS = 1_000_000
_EMPTY = MappingProxyType({})

# One append-only slot per attempt. The slot index is the fencing generation.
# Commit each transition with a single marker byte *after* staging its fields.
# A killed writer leaves either an unused slot or an expiring active lease.
_UNUSED, _ACTIVE, _DONE, _FAILED, _EXPIRED = range(5)
# Marker, scope, scratch path/directory/run digests, expiry and completion.
_SLOT = struct.Struct("!B32s32s32s32sQQ")
_NO_SCRATCH = (bytes(32),) * 3
_STAMP = struct.Struct("!Q")
_SIZE = MAX_ATTEMPTS * _SLOT.size


@dataclass(frozen=True)
class Scope:
    project: str
    trust_domain: str
    runner: str
    host: str
    execution_key: str

    def digest(self):
        for label in (self.project, self.trust_domain, self.runner, self.host):
            preflight.require(preflight.matches(preflight.LABEL, label), "invalid_scope")
        preflight.require(preflight.matches(preflight.HEX, self.execution_key), "invalid_scope")
        return bytes.fromhex(preflight.fingerprint(b"council/offline-claim/v1", asdict(self)))


@dataclass(frozen=True)
class _Lease:
    offset: int
    key: bytes
    expires: int
    pid: int
    scratch: tuple[bytes, bytes, bytes]


def _validate(scope, kind, workspace, profile, scratch_root):
    """Even followers must independently match the host's pinned execution."""
    preflight.require(type(scope) is Scope, "invalid_scope")
    key = scope.digest()
    preflight.require(kind in preflight.FILES, "invalid_kind")
    workspace = preflight.absolute(workspace)
    if scratch_root is not None:
        scratch_root = preflight.absolute(scratch_root)
        directory, = preflight.scratch_scope(scratch_root, workspace, kind)
    preflight.require(profile is not None, "missing_profile")
    preflight.require(not preflight.absolute(profile).is_relative_to(scratch_root or workspace),
                      "unsafe_profile")
    raw = preflight.read_small(profile, "profile", 64 * 1024)
    spec = preflight.parse_json(raw)
    preflight.require(isinstance(spec, dict) and all(
        spec.get(name) == getattr(scope, name) for name in ("project", "runner", "trust_domain")
    ), "scope_mismatch")
    pins, _ = preflight.inventory(kind, workspace)
    _, execution, _, run_id = preflight.environment(kind, workspace, pins, profile, scratch_root)
    preflight.require(execution == scope.execution_key, "execution_mismatch")
    preflight.require(raw == preflight.read_small(profile, "profile", 64 * 1024), "changed_profile")
    if scratch_root is None:
        return key, _NO_SCRATCH

    # Direct children only. Host labels separate independent claim authorities.
    def identity(field, value):
        return bytes.fromhex(preflight.fingerprint(
            b"council/offline-scratch/v1", {"host": scope.host, field: value}))

    return key, (identity("path", str(workspace)), identity("directory", directory),
                 identity("run", (str(scratch_root), run_id)))


def _pause(deadline):
    remaining = deadline - time.monotonic_ns()
    if remaining <= 0:
        raise TimeoutError
    time.sleep(min(remaining, 2 * _NS) / 1e9)


class Session:
    """Create once before fork. Join all children before leaving the context."""

    def __init__(self):
        self._local = threading.Lock()
        self._fd = os.memfd_create("council-offline-claims", os.MFD_CLOEXEC)
        try:
            os.ftruncate(self._fd, _SIZE)
        except BaseException:
            os.close(self._fd)
            raise

    def __enter__(self):
        preflight.require(self._fd >= 0, "closed_session")
        return self

    def __exit__(self, *_):
        if self._fd >= 0:
            os.close(self._fd)
            self._fd = -1

    @contextmanager
    def _locked(self, deadline):
        # POSIX record locks are per process, even on the inherited descriptor.
        # flock on that same open file description would not exclude siblings.
        # Serialize local threads too. Never hold either lock over a preparation.
        while not self._local.acquire(blocking=False):
            _pause(deadline)
        try:
            preflight.require(self._fd >= 0, "closed_session")
            while True:
                if time.monotonic_ns() >= deadline:
                    raise TimeoutError
                try:
                    fcntl.lockf(self._fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    _pause(deadline)
            try:
                yield
            finally:
                fcntl.lockf(self._fd, fcntl.LOCK_UN)
        finally:
            self._local.release()

    def _write(self, offset, data):
        if os.pwrite(self._fd, data, offset) != len(data):
            raise OSError

    def _claim(self, key, arrived, lease_ns, deadline, scratch=_NO_SCRATCH):
        with self._locked(deadline):
            data = os.pread(self._fd, _SIZE, 0)
            preflight.require(len(data) == _SIZE, "invalid_state")
            for index, row in enumerate(_SLOT.iter_unpack(data)):
                marker, digest, path, directory, run, expires, completed = row
                offset = index * _SLOT.size
                if marker == _UNUSED:
                    now = time.monotonic_ns()
                    if now >= deadline:
                        raise TimeoutError
                    expires = now + lease_ns
                    self._write(offset + 1, _SLOT.pack(_UNUSED, key, *scratch, expires, 0)[1:])
                    self._write(offset, bytes([_ACTIVE]))
                    return _Lease(offset, key, expires, os.getpid(), scratch)
                preflight.require(marker in (_ACTIVE, _EXPIRED, _DONE, _FAILED), "invalid_state")
                if marker == _EXPIRED or (marker != _ACTIVE and completed <= arrived):
                    continue
                if marker == _ACTIVE and time.monotonic_ns() >= expires:
                    self._write(offset, bytes([_EXPIRED]))
                    continue
                if digest != key:
                    if scratch != _NO_SCRATCH:
                        preflight.require(path != scratch[0] and directory != scratch[1],
                                          "repeated_workspace")
                        preflight.require(run != scratch[2], "repeated_run")
                    continue
                if marker == _ACTIVE:
                    return None  # Wait without the lock, then retry.
                # First overlapping completion, even if another wave has started.
                return "suppressed" if marker == _DONE else "duplicate_failed"
            raise preflight.Blocked("attempt_limit")

    def _finish(self, lease, success):
        if os.getpid() != lease.pid:
            return False
        try:
            with self._locked(lease.expires):
                row = os.pread(self._fd, _SLOT.size, lease.offset)
                if row != _SLOT.pack(_ACTIVE, lease.key, *lease.scratch, lease.expires, 0):
                    return False
                now = time.monotonic_ns()
                self._write(lease.offset + _SLOT.size - _STAMP.size, _STAMP.pack(now))
                if time.monotonic_ns() >= lease.expires:
                    return False
                self._write(lease.offset, bytes([_DONE if success else _FAILED]))
                # A stopped writer might resume inside the final write. Fence
                # it before releasing the lock or handing out any inputs.
                if time.monotonic_ns() >= lease.expires:
                    self._write(lease.offset, bytes([_EXPIRED]))
                    return False
                return True
        except TimeoutError:
            return False

    def prepare(self, scope, kind, workspace, profile, *, scratch_root=None,
                lease_ms=10_000, wait_ms=15_000):
        """Only an unexpired successful owner receives its own verified bytes."""
        arrived = time.monotonic_ns()
        try:
            preflight.require(all(type(t) is int and 1 <= t <= MAX_MS for t in (lease_ms, wait_ms)),
                              "invalid_duration")
            deadline = arrived + wait_ms * _NS
            key, scratch = _validate(scope, kind, workspace, profile, scratch_root)
            while True:
                claim = self._claim(key, arrived, lease_ms * _NS, deadline, scratch)
                if claim is not None:
                    break
                _pause(deadline)
            if isinstance(claim, str):
                return {"status": claim}, _EMPTY
            if time.monotonic_ns() >= claim.expires:
                return {"status": "fenced"}, _EMPTY

            batch = preflight.Batch(scratch_root=scratch_root)
            report = batch.prepare(kind, workspace, profile)
            success = report["eligible"] and report["execution_key"] == scope.execution_key
            if not self._finish(claim, success):
                return {"status": "fenced"}, _EMPTY
            if not success:
                reason = report.get("reason", "execution_mismatch")
                return {"status": "failed", "reason": reason}, _EMPTY
            return {"status": "prepared", "verified_bytes": report["verified_bytes"]}, batch.inputs
        except preflight.Blocked as error:
            return {"status": "blocked", "reason": str(error)}, _EMPTY
        except TimeoutError:
            return {"status": "timeout"}, _EMPTY
        except (OSError, ValueError, TypeError, RecursionError):
            return {"status": "blocked", "reason": "invalid_request_or_session"}, _EMPTY
