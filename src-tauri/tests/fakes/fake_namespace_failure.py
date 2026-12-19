#!/usr/bin/python3
"""Simulate an execution host with blocked namespaces and unrelated stderr."""
import sys

print("bwrap: Creating new namespace failed: Operation not permitted", file=sys.stderr)
print("private-fixture", file=sys.stderr)
sys.exit(1)
