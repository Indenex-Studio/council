"""Offline microbenchmark and bounded Council evidence importer."""
import argparse
import json
import statistics
import subprocess
import sys
from time import perf_counter_ns as clock

from fixtures import CASES, CONFIGS, PERMISSIONS, check, encode, fixture, solve

FAULTS = ("none", "correction", "failed", "abandoned")
LIMITS = dict(runs=1, workers=2, retries=1, elapsed_ms=120000, context_bytes=65536)
OPTIONAL = ("input_tokens", "output_tokens", "usage_pct", "parallel_efficiency")


def elapsed(start):
    return (clock() - start) / 1e6


def run(kind, phase, repeat, fault, startup):
    start = clock()
    payload, digest = fixture(kind)
    row = dict(config="baseline", category=kind, fixture=digest, phase=phase, repeat=repeat,
               injection=fault, startup_ms=startup, first_useful_ms=None, verified_ms=None,
               reviews=0, retries=0, human_actions=0, defects=0, escapes=None,
               tests=0, passed=0, context_bytes=0, status="abandoned",
               **dict.fromkeys(OPTIONAL))
    coordination = 0
    for attempt in range(2):
        dispatch = clock()
        request = json.loads(payload)
        row["context_bytes"] += len(payload)
        coordination += elapsed(dispatch)
        if fault == "abandoned":
            break
        candidate = solve(kind, request["data"])
        if fault == "failed" or (fault == "correction" and not attempt):
            candidate = {}
        integrated = json.loads(encode(candidate))
        useful = startup + elapsed(start)
        passed, tests = check(kind, integrated)
        row.update(passed=passed, tests=tests, reviews=attempt+1, retries=attempt)
        if passed == tests:
            row.update(status="verified", first_useful_ms=useful, verified_ms=startup+elapsed(start))
            break
        row["defects"] += tests - passed
        row["status"] = "failed"
    row.update(coordination_ms=coordination, elapsed_ms=startup+elapsed(start))
    return row


def batch(repeats):
    rows = []
    for i in range(repeats):
        for kind in CASES:
            # Time imports from the parent. Reuse only the interpreter for warm.
            start = clock()
            result = subprocess.run([sys.executable, "-B", __file__, "--child", kind, str(i)],
                                    input=str(start).encode(), capture_output=True, check=True, timeout=5)
            cold, warm = json.loads(result.stdout)
            rows.extend([cold, warm])
    if any(row["status"] != "verified" for row in rows):
        raise RuntimeError("offline reference failed acceptance")
    rows.extend(run("bug", "warm", 0, fault, 0) for fault in FAULTS[1:])
    if [row["status"] for row in rows[-3:]] != ["verified", "failed", "abandoned"]:
        raise RuntimeError("failure injection did not exercise expected gates")
    return rows


def contract(config, kind, phase):
    payload, digest = fixture(kind)
    return dict(config=config, category=kind, phase=phase, fixture=digest,
                request=json.loads(payload), limits=LIMITS, speed="standard")


def import_trace(trace, config, kind, phase):
    """Consume one terminal Council event. No command execution or provider access."""
    plan = contract(config, kind, phase)
    if config not in CONFIGS[1:] or phase not in ("cold", "warm") or trace["plan"] != plan:
        raise ValueError("plan mismatch")
    row = dict(config=config, category=kind, phase=phase, fixture=plan["fixture"],
               injection="none", status=trace["status"])
    if row["status"] not in ("verified", "failed", "abandoned"):
        raise ValueError("invalid status")
    for key in (*LIMITS, "startup_ms", "first_useful_ms", "coordination_ms", "reviews",
                "human_actions", "defects", "escapes", "input_tokens", "output_tokens",
                "usage_pct", "worker_ms"):
        value = trace.get(key)
        if value is None and key not in LIMITS:
            row[key] = None
            continue
        if type(value) not in (int, float) or not 0 <= value <= LIMITS.get(key, sys.maxsize):
            raise ValueError(key)
        if not key.endswith("_ms") and key != "usage_pct" and type(value) is not int:
            raise ValueError(key)
        row[key] = value
    if row["workers"] != (1 if config.startswith("single_") else 2) and config != "automatic":
        raise ValueError("worker count")
    if row["runs"] != 1 or not row["workers"] or trace["permissions"] != PERMISSIONS:
        raise ValueError("invalid scope")
    if row["usage_pct"] is not None and row["usage_pct"] > 100:
        raise ValueError("usage_pct")
    for key in ("startup_ms", "coordination_ms", "first_useful_ms"):
        if row[key] is not None and row[key] > row["elapsed_ms"]:
            raise ValueError(key)
    capacity = row["workers"] * row["elapsed_ms"]
    busy = row["worker_ms"]
    if busy is not None and busy > capacity:
        raise ValueError("worker_ms")
    row["parallel_efficiency"] = (busy / capacity if busy is not None and capacity
                                  and row["workers"] > 1 else None)
    row["passed"], row["tests"] = check(kind, trace["result"]) if "result" in trace else (None, None)
    if row["status"] == "verified" and (not row["tests"] or row["passed"] != row["tests"]
                                       or row["escapes"] != 0):
        row["status"] = "failed"
    row["verified_ms"] = row["elapsed_ms"] if row["status"] == "verified" else None
    return row


def table(rows):
    for row in rows:
        if row["config"] not in CONFIGS or row["status"] not in ("verified", "failed", "abandoned"):
            raise ValueError("unexpected group or status")
        if row["fixture"] != fixture(row["category"])[1]:
            raise ValueError("fixture mismatch")
        if row["status"] == "verified" and (
            not row["tests"] or row["passed"] != row["tests"] or row["verified_ms"] is None
            or (row["escapes"] != 0 and not (row["config"] == "baseline" and row["escapes"] is None))
        ):
            raise ValueError("invalid verified observation")
        if row["status"] != "verified" and row["verified_ms"] is not None:
            raise ValueError("unverified timing")
    fields = ("startup_ms", "coordination_ms", "first_useful_ms", "verified_ms", "elapsed_ms",
              "defects", "escapes", "passed", "tests", "retries", "reviews", "human_actions",
              "context_bytes", *OPTIONAL)
    header = ["config", "phase", "injection", "verified", "failed", "abandoned", *fields]
    print("| " + " | ".join(header) + " |")
    print("|" + "---|" * len(header))
    for config in CONFIGS:
        group = [r for r in rows if r["config"] == config]
        for phase, fault in sorted({(r["phase"], r["injection"]) for r in group} or {("-", "-")}):
            sample = [r for r in group if r["phase"] == phase and r["injection"] == fault]
            values = [config, phase, fault]
            for status in ("verified", "failed", "abandoned"):
                values.append(str(sum(r["status"] == status for r in sample)) if sample else "unknown")
            for field in fields:
                nums = [r.get(field) for r in sample]
                values.append(f"{statistics.median(nums):.6g}" if nums and None not in nums else "unknown")
            print("| " + " | ".join(values) + " |")


def main():
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--child", nargs=2, help=argparse.SUPPRESS)
    mode.add_argument("--plan", nargs=3, metavar=("CONFIG", "CATEGORY", "PHASE"))
    mode.add_argument("--import-council", nargs=3, metavar=("CONFIG", "CATEGORY", "PHASE"))
    mode.add_argument("--table", action="store_true")
    parser.add_argument("--repeats", choices=range(1, 6), type=int, default=3)
    args = parser.parse_args()
    if args.child:
        kind, index = args.child
        start = int(sys.stdin.buffer.read())
        cold = run(kind, "cold", int(index), "none", elapsed(start))
        rows = [cold, run(kind, "warm", int(index), "none", 0)]
    elif args.plan:
        config, kind, phase = args.plan
        if config not in CONFIGS[1:] or phase not in ("cold", "warm") or kind not in CASES:
            parser.error("invalid plan")
        rows = contract(config, kind, phase)
    elif args.import_council:
        data = sys.stdin.buffer.read(131073)
        if len(data) > 131072:
            parser.error("trace too large")
        rows = [import_trace(json.loads(data), *args.import_council)]
    elif args.table:
        return table(json.load(sys.stdin))
    else:
        rows = batch(args.repeats)
    print(json.dumps(rows, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
