"""Small, data-only tasks. Never execute a candidate's code."""
import json
from hashlib import sha256

# Objective, isolated input, pinned acceptance fields.
CASES = {
    "bug": ("Repair inclusive page count for size 10", [0, 1, 10, 11],
            {"pages": [0, 1, 1, 2]}),
    "feature": ("Add stable case-insensitive deduplication", ["A", "b", "a"],
                {"items": ["A", "b"]}),
    "debug": ("Identify first failing stage and cause", ["load ok", "parse EOF", "save skipped"],
              {"stage": "parse", "cause": "EOF"}),
    "refactor": ("Extract shared prefix and preserve suffix order", ["ui/open", "ui/save"],
                 {"prefix": "ui/", "suffixes": ["open", "save"]}),
    "architecture": ("Layer dependencies first, grouping independent modules",
                     {"ui": ["api"], "cli": ["api"], "api": ["store"], "store": []},
                     {"layers": [["store"], ["api"], ["cli", "ui"]]}),
    "tests": ("Give immediately adjacent rejected integer cases for inclusive range", [1, 9],
              {"below": 0, "above": 10}),
    "review": ("Find 1-based line that discards errors and name fix",
               ["try: save()", "except IOError: pass"], {"line": 2, "fix": "raise"}),
    "graphical_implementation": ("Rasterize a centered plus one pixel thick, # on .", 3,
                                 {"pixels": [".#.", "###", ".#."]}),
    "visual_verification": ("Locate changed pixels from reference to actual, zero-based x,y",
                            [[".#.", "###", ".#."], [".#.", "##.", ".#."]],
                            {"changed": [[2, 1]]}),
    "parallel": ("Integrate independent shard sums by key", {"left": [2, 4], "right": [3, 6]},
                 {"left": 6, "right": 9}),
}
CONFIGS = ("baseline", "single_sonnet", "single_sol", "single_astra_medium",
           "single_astra_high", "single_opus", "parallel_sonnet", "mixed_sonnet_sol",
           "astra_led", "opus_led", "automatic")
PERMISSIONS = ["read_input", "return_json"]


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def fixture(kind):
    objective, data, expected = CASES[kind]
    payload = encode(dict(category=kind, objective=objective, data=data,
                          output_keys=sorted(expected), permissions=PERMISSIONS))
    return payload, sha256(payload + encode(expected)).hexdigest()


def check(kind, result):
    expected = CASES[kind][2]
    if not isinstance(result, dict) or result.keys() != expected.keys():
        return 0, len(expected)
    return sum(encode(result[k]) == encode(v) for k, v in expected.items()), len(expected)


def solve(kind, data):
    """Serial local reference worker. No access to acceptance values needed."""
    if kind == "bug":
        return {"pages": [(n + 9) // 10 for n in data]}
    if kind == "feature":
        unique = {}
        for item in data:
            unique.setdefault(item.casefold(), item)
        return {"items": list(unique.values())}
    if kind == "debug":
        stage, cause = next(line.split() for line in data if not line.endswith(" ok"))
        return dict(stage=stage, cause=cause)
    if kind == "refactor":
        prefix = data[0].split("/")[0] + "/"
        return dict(prefix=prefix, suffixes=[s.removeprefix(prefix) for s in data])
    if kind == "architecture":
        layers = []
        while data:
            ready = sorted(k for k, deps in data.items() if not set(data).intersection(deps))
            if not ready:
                raise ValueError("cycle")
            layers.append(ready)
            for k in ready:
                del data[k]
        return dict(layers=layers)
    if kind == "tests":
        return dict(below=data[0]-1, above=data[1]+1)
    if kind == "review":
        return dict(line=next(i for i, s in enumerate(data, 1) if ": pass" in s), fix="raise")
    if kind == "graphical_implementation":
        return dict(pixels=["".join("#" if data//2 in (x, y) else "." for x in range(data))
                            for y in range(data)])
    if kind == "visual_verification":
        return dict(changed=[[x, y] for y, rows in enumerate(zip(*data))
                             for x, pair in enumerate(zip(*rows)) if pair[0] != pair[1]])
    if kind == "parallel":
        return {key: sum(values) for key, values in data.items()}
    raise ValueError(kind)
