"""Bounded in-memory baseline for the two-check observer, excluding setup and I/O."""

from math import ceil
from statistics import median
from time import perf_counter

from test_mock import NOW, simulate
from verify import evaluate


def main():
    plan, results, evidence = simulate()
    deadline = perf_counter() + 10
    for label, provider, expected in (("untrusted", None, "requires_verification"),
                                      ("simulated", evidence, "ready")):
        samples = []
        for i in range(105):
            start = perf_counter()
            if start >= deadline:
                raise SystemExit("Baseline exceeded 10 seconds")
            decision = evaluate(plan, results, now=NOW, evidence=provider)
            elapsed_ms = (perf_counter() - start) * 1000
            if decision["status"] != expected:
                raise SystemExit("Unexpected baseline status")
            if i >= 5:
                samples.append(elapsed_ms)
        p95 = sorted(samples)[ceil(len(samples) * 0.95) - 1]
        print(f"{label} n={len(samples)} median={median(samples):.3f} ms "
              f"p95={p95:.3f} ms total={sum(samples):.1f} ms")


if __name__ == "__main__":
    main()
