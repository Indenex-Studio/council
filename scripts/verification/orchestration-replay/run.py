"""Replay fixed synthetic requests against the unmodified T234 policy."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
PIN = "3055e62015bcd7686d7fac1fcbf95819ca726515"
DIGEST = "c5821e0988c7187add66b83494dbd57ff17b241721e7ef6682ef131f0888d766"
NOW = 1_795_000_000_000
A, B = "synthetic-a", "synthetic-b"


def source(path):
    return subprocess.check_output(
        ["git", "--no-lazy-fetch", "--no-replace-objects", "cat-file", "blob",
         f"{PIN}:src-tauri/{path}"], cwd=HERE
    )


def run(inputs):
    policy = source("src/orchestration/policy.rs")
    if hashlib.sha256(policy).hexdigest() != DIGEST:
        raise SystemExit("Unexpected policy source")
    cargo = shutil.which("cargo") or Path.home() / ".cargo/bin/cargo"
    with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="council-replay-") as tmp:
        root = Path(tmp)
        (root / "policy.rs").write_bytes(policy)
        shutil.copyfile(HERE / "main.rs", root / "main.rs")
        (root / "Cargo.lock").write_bytes(source("Cargo.lock"))
        (root / "Cargo.toml").write_text("""[package]
name = "orchestration-replay"
version = "0.0.0"
edition = "2021"

[[bin]]
name = "replay"
path = "main.rs"

[dependencies]
serde_json = "=1.0.157"
""")
        env = dict(os.environ, TMPDIR=tmp, CARGO_NET_OFFLINE="true",
                   CARGO_TARGET_DIR=str(root / "target"),
                   PATH=f"{Path(cargo).parent}:{os.environ['PATH']}")
        subprocess.run([cargo, "build", "--release", "--offline", "--quiet"],
                       cwd=root, env=env, check=True)
        output = subprocess.check_output([root / "target/release/replay"], cwd=root,
                                         input=json.dumps(inputs).encode(), env=env)
        return json.loads(output)


def cases():
    # Each row gets a new registry and allowances. No state carries across tasks.
    rows = []

    def add(name, kind, expected, *, first=None, second=None, quota=None, other=None,
            effort="medium", refusal=None, **request):
        def model(provider, identifier, change):
            return dict(id=identifier, provider=provider, verified=True, current=True,
                        available=True, account_available=True, billing="subscription",
                        subscription_included=True, quality=90, speeds=["standard"],
                        efforts=["medium", "high"], context_window=128000,
                        capabilities=["coding", "testing", "review", "vision", "architecture"]) | (change or {})

        def usage(provider, change):
            return dict(provider=provider, observed_at_ms=NOW, remaining_pct=80,
                        weekly_remaining_pct=80, reset_at_ms=NOW + 3600000,
                        weekly_reset_at_ms=NOW + 86400000) | (change or {})

        inputs = dict(task_kind=kind, profile="balanced", now_ms=NOW,
                      models=[model("codex", A, first), model("claude", B, second)],
                      usage=[usage("codex", quota), usage("claude", other)],
                      preferred=[A], fallbacks=[B]) | request
        if refusal:
            answer = dict(status="blocked", provider=None, model=None, effort=None,
                          speed=None, reason=refusal)
        else:
            answer = dict(status="selected", provider={A: "codex", B: "claude"}[expected],
                          model=expected, effort=effort, speed="standard")
        rows.append((name, inputs, answer))

    pin = {"project": {"model": A, "pinned": True}}
    exhausted = {"remaining_pct": 0}
    weekly = {"weekly_remaining_pct": 0}
    add("coding baseline", "coding", A)
    add("tests lose coding and test support", "tests", B, first={"capabilities": ["review"]})
    add("architecture quality drops", "architecture", B, risk="high", effort="high",
        first={"quality": 70})
    add("visual loses vision", "visual_qa", B, first={"capabilities": ["coding"]})
    add("long context", "coding", B, context_tokens=90000, first={"context_window": 32000})
    add("independent review", "review", B, author_provider="codex", cross_provider_review="require")
    add("short exhausted", "coding", B, quota=exhausted)
    add("weekly exhausted after short reset", "tests", B,
        quota=weekly | exhausted | {"reset_at_ms": NOW - 1})
    add("conservation reserve", "coding", B, profile="conservation", quota={"remaining_pct": 12})
    add("allowance refreshed", "coding", A, quota={"remaining_pct": 90})
    add("billing unknown", "architecture", B, first={"billing": "unknown"})
    add("credit route excluded", "tests", B, first={"requires_credits": True})
    add("both exhausted", "coding", None, quota=exhausted, other=weekly,
        refusal="weekly allowance exhausted or reserved")
    add("no vision", "visual_qa", None, first={"capabilities": []}, second={"capabilities": []},
        refusal="visual input unsupported")
    add("no independent reviewer", "review", None, author_provider="codex",
        cross_provider_review="require", second={"available": False},
        refusal="unverified or unavailable on account")
    add("pin overrides preference", "tests", A, scopes=pin, preferred=[B], fallbacks=[A])
    add("manual model and effort", "coding", B, effort="high",
        scopes={"agent": {"model": B, "provider": "claude", "effort": "high", "pinned": True}})
    add("pin exhausted", "coding", None, scopes=pin, quota=exhausted,
        refusal="short allowance exhausted or reserved")
    add("pin lacks vision", "visual_qa", None, scopes=pin, first={"capabilities": ["coding"]},
        refusal="visual input unsupported")
    add("pin denied", "coding", None, scopes=pin, denied=[A], refusal="excluded by scope")
    add("pin unsupported effort", "tests", None,
        scopes={"task": {"model": A, "effort": "high", "pinned": True}},
        first={"efforts": ["medium"]}, refusal="pinned effort unsupported or below floor")
    add("conflicting pins", "coding", None,
        scopes=pin | {"task": {"model": B, "pinned": True}}, refusal="conflicting pins")
    # Negative fixtures only. These names and flags never reach a transport.
    add("Fable flag excluded", "coding", B, first={"fable": True})
    forbidden = "synthetic-FaBlE"
    add("Fable name pinned", "coding", None, first={"id": forbidden},
        model=forbidden, pinned=True, refusal="Fable requires separate operator authorization")
    return rows


def main():
    rows = cases()
    result = run([inputs for _, inputs, _ in rows])
    counts = {}
    failures = []
    for (name, inputs, expected), out in zip(rows, result.pop("decisions"), strict=True):
        pinned = inputs.get("pinned") or any(
            scope.get("pinned") for scope in inputs.get("scopes", {}).values())
        if expected["status"] == "blocked":
            group = "refusal"
        elif pinned or expected["model"] in inputs["preferred"]:
            group = "selection"
        else:
            group = "fallback"
        actual = {k: out.get(k) for k in expected}
        ok = actual == expected and expected.keys() <= out.keys()
        trace = out.get("trace") or {}
        if group == "fallback":
            ok &= trace.get("selection") == "fallback"
        if pinned and group == "selection":
            ok &= trace.get("selection") == "pinned"
        if "Fable" in name:
            ok &= any(row.get("model") == inputs["models"][0]["id"]
                      and row.get("rejected") == "Fable requires separate operator authorization"
                      for row in trace.get("candidates", []))
        if not ok:
            failures.append(dict(case=name, expected=expected, actual=out))
        groups = ["all", group]
        if pinned:
            groups.append("manual_pins")
        if "Fable" in name:
            groups.append("fable_exclusion")
        for category in groups:
            score = counts.setdefault(category, {"matched": 0, "cases": 0})
            score["cases"] += 1
            score["matched"] += int(ok)
    print(json.dumps(dict(pin=PIN, policy_sha256=DIGEST, simulated_cases=counts,
                          failures=failures, **result), indent=2))
    return int(bool(failures))


if __name__ == "__main__":
    raise SystemExit(main())
