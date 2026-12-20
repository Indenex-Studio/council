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
TOOLS = {"rust": {"cargo", "rustc", "cc"}, "npm": {"node", "npm"}}
MIB = 1 << 20
MAX_OBJECT = 32 * MIB
MAX_TOTAL = 256 * MIB
MAX_PACKAGES = 2048
HEX = r"[0-9a-f]{64}"
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?"


class Blocked(Exception):
    """Only fixed diagnostic codes may leave the preflight."""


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
    require(path.anchor == "/" and ".." not in path.parts, "unsafe_path")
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
    require(doc["version"] in (3, 4) and isinstance(packages, list)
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


def tarballs(manifest, lock):
    root, doc = parse_json(manifest), parse_json(lock)
    packages = doc["packages"]
    require(doc["lockfileVersion"] == 3 and isinstance(packages, dict)
            and 2 <= len(packages) <= MAX_PACKAGES + 1, "unsupported_lock")
    locked = packages[""]
    require((root["name"], root["version"]) == (locked["name"], locked["version"]),
            "manifest_mismatch")
    for field in ("dependencies", "devDependencies", "optionalDependencies", "peerDependencies"):
        require(root.get(field, {}) == locked.get(field, {}), "manifest_mismatch")
    for location, package in packages.items():
        if not location:
            continue
        name = location.rsplit("node_modules/", 1)[-1]
        require(matches(r"(?:node_modules/(?:@[\w-][\w.-]*/)?[\w-][\w.-]*/)*"
                        r"node_modules/(?:@[\w-][\w.-]*/)?[\w-][\w.-]*", location)
                and matches(VERSION, package["version"]) and not package.get("link"),
                "invalid_package")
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
