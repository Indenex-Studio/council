"""Compare one candidate's authenticated inventory with a trusted host request.

This is an advisory, in-memory check. It cannot select a runner, authorize a
launch, measure a machine, or replace verification inside the actual workspace.
"""
if __package__:
    from .preflight import Blocked, HEX, LABEL, MAX_PACKAGES, TOOLS, VERSION, matches, parse_json
else:
    from preflight import Blocked, HEX, LABEL, MAX_PACKAGES, TOOLS, VERSION, matches, parse_json


RECEIPT = "receipt-harness"
TOOL_NAMES = {**TOOLS, RECEIPT: TOOLS["rust"] | {"git", "printf"}}
RECEIPT_INPUTS = {"original_lock", "reduced_lock", "manifest", "harness", "sources", "offline_index"}
SCOPE = ("kind", "project", "runner", "trust_domain")
PLATFORM = ("target", "runner_image_sha256", "policy_sha256")
FIELDS = {*SCOPE, *PLATFORM, "tools", "inputs"}
TIMES = {"observed_at", "expires_at"}


def _valid(doc, *, observed):
    """Only an observation can explicitly report an absent tool or input (null)."""
    if not isinstance(doc, dict) or doc.keys() != (FIELDS | TIMES if observed else FIELDS):
        return False
    kind, tools, inputs = doc["kind"], doc["tools"], doc["inputs"]
    if not (isinstance(kind, str) and kind in TOOL_NAMES
            and all(matches(LABEL, doc[key]) for key in ("project", "runner", "trust_domain", "target"))
            and matches(HEX, doc["runner_image_sha256"]) and matches(HEX, doc["policy_sha256"])
            and isinstance(tools, dict) and tools.keys() == TOOL_NAMES[kind]
            and isinstance(inputs, dict) and len(inputs) <= MAX_PACKAGES + 6):
        return False
    for name, pin in tools.items():
        if observed and pin is None:
            continue
        # GNU coreutils reports a two-part version on T219's reference host.
        version = rf"(?:{VERSION}|[0-9]+\.[0-9]+)" if name == "printf" else VERSION
        if not (isinstance(pin, dict) and pin.keys() == {"version", "sha256"}
                and matches(version, pin["version"]) and matches(HEX, pin["sha256"])):
            return False

    required = RECEIPT_INPUTS if kind == RECEIPT else {"manifest", "lock"}
    archives = inputs.keys() - required
    if not (required <= inputs.keys() and 1 <= len(archives) <= MAX_PACKAGES):
        return False
    if kind == RECEIPT:
        if len(archives) != 36 or not all(matches(r"archive:[a-zA-Z0-9_-]{1,100}-" + VERSION, k)
                                          for k in archives):
            return False
    elif not all(matches(r"archive:[a-zA-Z0-9@_][a-zA-Z0-9._+/@-]{0,255}", k) for k in archives):
        return False
    for key, digest in inputs.items():
        if observed and digest is None:
            continue
        algorithm = r"[0-9a-f]{128}" if kind == "npm" and key in archives else HEX
        if not matches(algorithm, digest):
            return False
    if observed:
        return (all(type(doc[k]) is int and doc[k] >= 0 for k in TIMES)
                and doc["observed_at"] < doc["expires_at"])
    return ((kind != RECEIPT or doc["target"] == "x86_64-unknown-linux-gnu")
            and len({inputs[k] for k in archives}) == len(archives))


def assess(requirements, inventory, *, authenticate=None, now, max_age):
    """The host supplies requirements, a trusted clock (seconds) and verifier.

    authenticate(raw_bytes) must verify provenance and authority for this
    inventory purpose and scope, independent of any worker assertion.
    """
    if not (_valid(requirements, observed=False) and type(now) is int and now >= 0
            and type(max_age) is int and max_age > 0):
        return {"status": "unknown", "reason": "invalid_request"}
    if inventory is None:
        return {"status": "unknown", "reason": "missing_inventory"}
    if type(inventory) is not bytes or not 0 < len(inventory) <= 1 << 20:
        return {"status": "unknown", "reason": "invalid_inventory"}
    try:
        verified = callable(authenticate) and authenticate(inventory) is True
    except Exception:
        verified = False
    if not verified:
        return {"status": "unknown", "reason": "unauthenticated"}
    try:
        facts = parse_json(inventory)
    except (Blocked, ValueError, RecursionError):
        return {"status": "unknown", "reason": "invalid_inventory"}
    if not _valid(facts, observed=True):
        return {"status": "unknown", "reason": "invalid_inventory"}
    if any(facts[k] != requirements[k] for k in SCOPE):
        return {"status": "unknown", "reason": "scope_mismatch"}
    if facts["observed_at"] > now or now >= facts["expires_at"] or now - facts["observed_at"] > max_age:
        return {"status": "unknown", "reason": "not_fresh"}
    if facts["inputs"].keys() != requirements["inputs"].keys():
        return {"status": "unknown", "reason": "different_input_set"}
    for key in PLATFORM:
        if facts[key] != requirements[key]:
            return {"status": "unsuitable", "reason": key.removesuffix("_sha256") + "_mismatch"}
    for name in ("tool", "input"):
        pins = requirements[name + "s"]
        for key in sorted(pins):
            value = facts[name + "s"][key]
            if value != pins[key]:
                reason = "missing_" + name if value is None else name + "_mismatch"
                return {"status": "unsuitable", "reason": reason, name: key}
    return {"status": "suitable", "reason": "matched"}
