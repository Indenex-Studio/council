"""Inventory pinned Rust or npm archives and deduplicate verified bytes offline."""
import argparse
import base64
from collections import Counter
from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys
import tomllib
from types import MappingProxyType


ROOT = Path(__file__).resolve().parents[3]
FILES = {"rust": ("Cargo.toml", "Cargo.lock"), "npm": ("package.json", "package-lock.json")}
NESTED_RUST = "src-tauri"
OUTPUTS = {"rust": "target", "npm": "node_modules"}
TOOLS = {"rust": {"cargo", "rustc", "cc"}, "npm": {"node", "npm"}}
REQUIRED = {"rust": {"--frozen"}, "npm": {"--offline", "--ignore-scripts"}}
OPTIONAL = {
    "rust": {"--lib", "--offline", "--locked", "--no-run", "--no-default-features",
             "--all-features", "-j2", "--message-format=json-render-diagnostics"},
    "npm": {"--no-audit", "--no-fund", "--include=dev"},
}
MIB = 1 << 20
MAX_OBJECT = 32 * MIB
MAX_TOTAL = 256 * MIB
MAX_PACKAGES = 2048
MAX_REQUESTS = 16
HEX = r"[0-9a-f]{64}"
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?"
LABEL = r"[a-zA-Z0-9][a-zA-Z0-9._/-]{0,127}"


class Blocked(Exception):
    """Only fixed diagnostic codes may leave the preflight."""

    def __init__(self, reason, *, tool=None):
        super().__init__(reason)
        self.tool = tool


def require(condition, code):
    if not condition:
        raise Blocked(code)


def matches(pattern, value):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def parse_json(data):
    def unique(pairs):
        result = dict(pairs)
        require(len(result) == len(pairs), "duplicate_key")
        return result

    def invalid(_):
        raise Blocked("invalid_json")

    return json.loads(data.decode(), object_pairs_hook=unique, parse_constant=invalid)


def absolute(path):
    path = Path(path)
    require(path.anchor == "/" and ".." not in path.parts and "\0" not in str(path), "unsafe_path")
    return path


@contextmanager
def opened(path, role):
    """Walk every component without following links, including snapshot parents."""
    parts = absolute(path).parts
    require(len(parts) > 1, "unsafe_path")
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    parent = os.open("/", flags | os.O_DIRECTORY)
    try:
        for name in parts[1:-1]:
            child = os.open(name, flags | os.O_DIRECTORY, dir_fd=parent)
            os.close(parent)
            parent = child
        fd = os.open(parts[-1], flags, dir_fd=parent)
        with os.fdopen(fd, "rb") as stream:
            info = os.fstat(stream.fileno())
            require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1, "unsafe_" + role)
            yield stream, info
    except FileNotFoundError:
        raise Blocked("missing_" + role) from None
    except OSError:
        raise Blocked("unsafe_" + role) from None
    finally:
        os.close(parent)


def identity(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def read_checked(stream, info, role):
    data = stream.read(info.st_size + 1)
    require(len(data) == info.st_size and identity(os.fstat(stream.fileno())) == identity(info),
            "changed_" + role)
    return data


def read_small(path, role, limit=2 * MIB):
    with opened(path, role) as (stream, info):
        require(0 < info.st_size <= limit, "invalid_" + role)
        return read_checked(stream, info, role)


@dataclass(frozen=True)
class Archive:
    algorithm: str
    digest: str
    relative: str

    @property
    def key(self):
        return f"{self.algorithm}:{self.digest}"


def crates(manifest, lock):
    root = tomllib.loads(manifest.decode())["package"]
    doc = tomllib.loads(lock.decode())
    packages = doc["package"]
    require(type(doc["version"]) is int and doc["version"] in (3, 4) and isinstance(packages, list)
            and 2 <= len(packages) <= MAX_PACKAGES + 1, "unsupported_lock")
    roots = 0
    seen = set()
    for package in packages:
        name, version = package["name"], package["version"]
        require(matches(r"[a-zA-Z0-9_-]{1,100}", name) and matches(VERSION, version),
                "invalid_package")
        if "source" not in package:
            require((name, version) == (root["name"], root["version"])
                    and "checksum" not in package, "unsupported_local_dependency")
            roots += 1
            continue
        require(package["source"] == "registry+https://github.com/rust-lang/crates.io-index",
                "unsupported_source")
        checksum = package.get("checksum")
        require(matches(HEX, checksum), "invalid_checksum")
        require((name, version) not in seen, "duplicate_package")
        seen.add((name, version))
        yield Archive("sha256", checksum, f"{name}-{version}.crate")
    require(roots == 1, "manifest_mismatch")
    if root["name"] == "receipt_harness":
        # The reference Linux build used 23 archives, but that observation
        # cannot replace the complete, independently pinned reduced lock.
        require(root["version"] == "0.0.0" and len(seen) == 36, "invalid_receipt_lock")


def tarballs(manifest, lock):
    root, doc = parse_json(manifest), parse_json(lock)
    packages = doc["packages"]
    require(type(doc["lockfileVersion"]) is int and doc["lockfileVersion"] == 3
            and isinstance(packages, dict)
            and 2 <= len(packages) <= MAX_PACKAGES + 1, "unsupported_lock")
    locked = packages[""]
    require((root["name"], root["version"]) == (locked["name"], locked["version"]),
            "manifest_mismatch")
    for field in ("dependencies", "devDependencies", "optionalDependencies", "peerDependencies"):
        require(root.get(field, {}) == locked.get(field, {}), "manifest_mismatch")
    for location, package in packages.items():
        if not location:
            continue
        parts = location.removeprefix("node_modules/").split("/node_modules/")
        require(location.startswith("node_modules/")
                and all(matches(r"(?:@[\w-][\w.-]*/)?[\w-][\w.-]*", part) for part in parts)
                and matches(VERSION, package["version"]) and not package.get("link"),
                "invalid_package")
        name = parts[-1]
        filename = name.split("/")[-1] + "-" + package["version"] + ".tgz"
        require(package.get("resolved") == f"https://registry.npmjs.org/{name}/-/{filename}",
                "unsupported_source")
        sri = package.get("integrity")
        require(matches(r"sha512-[A-Za-z0-9+/]{86}==", sri), "invalid_checksum")
        raw = base64.b64decode(sri[7:], validate=True)
        require(base64.b64encode(raw).decode() == sri[7:], "invalid_checksum")
        digest = raw.hex()
        yield Archive("sha512", digest, f"sha512/{digest[:2]}/{digest[2:4]}/{digest[4:]}")


def inventory(kind, workspace):
    manifest_name, lock_name = FILES[kind]
    manifest = read_small(workspace / manifest_name, "manifest")
    lock = read_small(workspace / lock_name, "lock")
    try:
        parse = crates if kind == "rust" else tarballs
        refs = Counter(parse(manifest, lock))
        require(len({item.key for item in refs}) == len(refs), "ambiguous_checksum")
    except (KeyError, TypeError, ValueError, AttributeError, RecursionError):
        raise Blocked("invalid_input") from None
    pins = {"manifest_sha256": hashlib.sha256(manifest).hexdigest(),
            "lock_sha256": hashlib.sha256(lock).hexdigest()}
    return pins, refs


def verify_tool(tool, workspace, archives):
    require(isinstance(tool, dict) and tool.keys() == {"path", "version", "sha256"}
            and matches(VERSION, tool["version"]) and matches(HEX, tool["sha256"]), "invalid_tool")
    path = absolute(tool["path"])
    require(not path.is_relative_to(workspace) and not path.is_relative_to(archives), "unsafe_tool")
    # The trusted runner supplies the version-to-executable binding. Never run a
    # version command, a rustup shim, a package manager or a workspace executable.
    with opened(path, "tool") as (stream, info):
        require(0 < info.st_size <= 256 * MIB and info.st_mode & 0o111, "invalid_tool")
        digest = hashlib.sha256()
        remaining = info.st_size
        while remaining:
            chunk = stream.read(min(remaining, MIB))
            require(chunk, "changed_tool")
            digest.update(chunk)
            remaining -= len(chunk)
        require(identity(info) == identity(os.fstat(stream.fileno())), "changed_tool")
        require(digest.hexdigest() == tool["sha256"], "tool_mismatch")


def normalized_flags(kind, flags):
    """Accept exactly T219's two spellings of two jobs. Never parse a shell string."""
    require(isinstance(flags, list) and all(isinstance(f, str) for f in flags), "invalid_flags")
    result = []
    tokens = iter(flags)
    for flag in tokens:
        if kind == "rust" and flag == "-j":
            require(next(tokens, None) == "2", "invalid_flags")
            flag = "-j2"
        result.append(flag)
    chosen = set(result)
    require(len(chosen) == len(result) and REQUIRED[kind] <= chosen <= REQUIRED[kind] | OPTIONAL[kind]
            and not {"--no-default-features", "--all-features"} <= chosen, "invalid_flags")
    return result


def fingerprint(domain, fields):
    encoded = json.dumps(fields, sort_keys=True, separators=(",", ":")).encode()
    return hashlib.sha256(domain + b"\0" + encoded).hexdigest()


def scratch_scope(root, workspace, kind, nested_rust=False):
    """The host reserves private siblings. Never infer permission from a path prefix."""
    attempt = workspace
    if nested_rust:
        require(kind == "rust" and workspace.name == NESTED_RUST, "unapproved_workspace")
        attempt = workspace.parent
    require(root != Path("/") and attempt.parent == root, "unapproved_workspace")
    directories = set()
    try:
        for path in dict.fromkeys((root, attempt, workspace)):
            info = path.stat(follow_symlinks=False)
            require(stat.S_ISDIR(info.st_mode) and info.st_uid == os.geteuid()
                    and not info.st_mode & 0o077, "unsafe_scratch")
            if path != root:
                directories.add((info.st_dev, info.st_ino))
        try:
            (workspace / OUTPUTS[kind]).lstat()
        except FileNotFoundError:
            return directories
    except OSError:
        raise Blocked("unsafe_scratch") from None
    raise Blocked("existing_output")


def environment(kind, workspace, pins, profile_path, scratch_root, nested_rust=False):
    require(profile_path is not None, "missing_profile")
    boundary = scratch_root or workspace
    require(not absolute(profile_path).is_relative_to(boundary), "unsafe_profile")
    profile = parse_json(read_small(profile_path, "profile", 64 * 1024))
    fields = {"kind", "workspace", "archives", "runner", "project", "trust_domain", "target",
              "policy_sha256", "runner_image_sha256", "tools", "flags", *pins}
    if scratch_root:
        fields.update({"original_lock_sha256", "source_sha256", "run_id"})
    require(isinstance(profile, dict) and profile.keys() == fields, "invalid_profile")
    require(profile["kind"] == kind and profile["workspace"] == str(workspace), "workspace_mismatch")
    for label in ("project", "runner", "trust_domain", "target"):
        require(matches(LABEL, profile[label]), "invalid_scope")
    for label in ("policy_sha256", "runner_image_sha256"):
        require(matches(HEX, profile[label]), "invalid_profile")
    for field, value in pins.items():
        require(profile[field] == value, field.removesuffix("_sha256") + "_mismatch")
    archives = absolute(profile["archives"])
    require(not archives.is_relative_to(boundary) and not boundary.is_relative_to(archives),
            "unsafe_archives")
    profile["flags"] = normalized_flags(kind, profile["flags"])
    tools = profile["tools"]
    require(isinstance(tools, dict) and tools.keys() <= TOOLS[kind], "invalid_tools")
    for name in sorted(TOOLS[kind]):
        try:
            require(name in tools, "missing_tool")
            verify_tool(tools[name], boundary, archives)
        except Blocked as error:
            raise Blocked(str(error), tool=name) from None

    output = workspace / OUTPUTS[kind]
    execution = {"workspace": str(workspace), "output": str(output)}
    if scratch_root:
        require(matches(HEX, profile["original_lock_sha256"])
                and matches(HEX, profile["source_sha256"])
                and matches(LABEL, profile["run_id"]), "invalid_profile")
        # Keep all other measured fields in the dependency key, including
        # BOTH locks. Only the host can opt into this path substitution.
        del profile["workspace"]
        profile["scratch_root"] = str(scratch_root)
        if nested_rust:
            # Separate this layout. Keys for direct children stay unchanged.
            profile["scratch_member"] = NESTED_RUST
        execution["run_id"] = profile.pop("run_id")
        execution["source_sha256"] = profile.pop("source_sha256")
    dependency_key = fingerprint(b"council/offline-archives/v2", profile)
    execution["dependency_key"] = dependency_key
    execution_key = fingerprint(b"council/offline-execution/v1", execution)
    return dependency_key, execution_key, archives, execution.get("run_id")


class Batch:
    """One in-process pool. Only the last complete scope can supply bytes."""

    def __init__(self, *, scratch_root=None, nested_rust=False):
        # Only a literal host opt-in changes the layout, never a profile field.
        require(type(nested_rust) is bool and (scratch_root is not None or not nested_rust),
                "unapproved_workspace")
        self._scratch_root = absolute(scratch_root) if scratch_root is not None else None
        self._nested_rust = nested_rust
        self._workspaces = set()
        self._directories = set()
        self._runs = set()
        self._clear()

    def _clear(self):
        self._dependency_key = None
        self._identities = {}
        self._inputs = MappingProxyType({})

    @property
    def inputs(self):
        return self._inputs

    def prepare(self, kind, workspace, profile_path=None, *, details=False):
        previous_key, previous, identities = self._dependency_key, self.inputs, self._identities
        self._clear()
        report = {"eligible": False, "kind": kind, "scope": "registry_archives",
                  "verified_bytes": 0, "reused_bytes": 0}
        try:
            require(kind in FILES, "invalid_kind")
            workspace = absolute(workspace)
            if self._scratch_root:
                require(len(self._runs) < MAX_REQUESTS, "batch_limit")
                directories = scratch_scope(self._scratch_root, workspace, kind, self._nested_rust)
                require(workspace not in self._workspaces
                        and self._directories.isdisjoint(directories), "repeated_workspace")
            pins, refs = inventory(kind, workspace)
            report.update(**pins, references=refs.total(), unique=len(refs))
            if details:
                report["objects"] = {a.key: {"references": n, "status": "unchecked"}
                                     for a, n in refs.items()}
            key, execution, archives, run_id = environment(
                kind, workspace, pins, profile_path, self._scratch_root, self._nested_rust)
            if self._scratch_root:
                require(run_id not in self._runs, "repeated_run")
                self._runs.add(run_id)
                self._workspaces.add(workspace)
                self._directories |= directories
            report.update(dependency_key=key, execution_key=execution, fingerprint=execution)
            inputs = {}
            statuses = Counter()
            total = 0
            for archive in refs:
                try:
                    with opened(archives / archive.relative, "archive") as (stream, info):
                        require(not info.st_mode & 0o222, "writable_archive")
                        require(0 < info.st_size <= MAX_OBJECT, "invalid_archive_size")
                        total += info.st_size
                        require(total <= MAX_TOTAL, "batch_too_large")
                        # The stat check can only invalidate a hit. The value
                        # reused is immutable, never a path or a reopened file.
                        if key == previous_key and identity(info) == identities[archive.key]:
                            data = previous[archive.key]
                            status = "reused"
                        else:
                            data = read_checked(stream, info, "archive")
                            digest = hashlib.new(archive.algorithm, data).hexdigest()
                            require(digest == archive.digest, "corrupt_archive")
                            status = "verified"
                        inputs[archive.key] = data
                        self._identities[archive.key] = identity(info)
                        report[status + "_bytes"] += len(data)
                except Blocked as error:
                    status = str(error)
                    report.setdefault("reason", status)
                statuses[status] += 1
                if details:
                    report["objects"][archive.key]["status"] = status
            report["counts"] = dict(statuses)
            if "reason" not in report:
                self._inputs = MappingProxyType(inputs)
                self._dependency_key = key
                report["eligible"] = True
        except Blocked as error:
            report["reason"] = str(error)
            if error.tool:
                report["tool"] = error.tool
        except (ValueError, TypeError, RecursionError, OSError):
            report["reason"] = "invalid_profile"
        return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=FILES)
    parser.add_argument("--workspace", type=Path, action="append",
                        help="manifest directory, one per profile in scratch mode")
    parser.add_argument("--scratch-root", type=Path, help="trusted private root for fresh siblings")
    parser.add_argument("--nested-rust", action="store_true",
                        help="trusted host approves only ATTEMPT/src-tauri below the scratch root")
    parser.add_argument("--profile", type=Path, action="append",
                        help="trusted host profile, repeat for adjacent worker requests")
    parser.add_argument("--details", action="store_true", help="include digest-level status")
    args = parser.parse_args()
    profiles = args.profile or [None]
    if len(profiles) > MAX_REQUESTS:
        parser.error(f"at most {MAX_REQUESTS} requests")
    if args.nested_rust and (not args.scratch_root or args.kind != "rust"):
        parser.error("nested mode requires rust and an approved scratch root")
    if args.scratch_root:
        if not args.profile or len(args.workspace or []) != len(profiles):
            parser.error("scratch mode requires one workspace per profile")
        workspaces = args.workspace
    else:
        if len(args.workspace or []) > 1:
            parser.error("multiple workspaces require an approved scratch root")
        default = ROOT / "src-tauri" if args.kind == "rust" else ROOT
        workspaces = (args.workspace or [default]) * len(profiles)
    try:
        batch = Batch(scratch_root=args.scratch_root.absolute() if args.scratch_root else None,
                      nested_rust=args.nested_rust)
    except Blocked:
        parser.error("unsafe scratch root")
    reports = [batch.prepare(args.kind, workspace.absolute(), path.absolute() if path else None,
                             details=args.details) for workspace, path in zip(workspaces, profiles)]
    print(json.dumps({"requests": reports}, sort_keys=True))
    return 0 if all(report["eligible"] for report in reports) else 1


if __name__ == "__main__":
    sys.exit(main())
