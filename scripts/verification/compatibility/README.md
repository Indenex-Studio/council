# Verification v1 contract compatibility

**Tests only.** Nothing here plans, executes, authenticates or approves. The
tests read two published commits from the local Git object store and check
that the Council adapter's fixtures and the Verification v1 contract agree
across their boundary. Neither commit is part of `main`.

| Side | Commit | Read from it |
| --- | --- | --- |
| Contract (T199) | `8ad18e999d9be9c2419d7fef612f90dc0089385d` | `docs/verification/v1/` schemas, `verify.py`, examples, conformance corpus |
| Council adapter (T214) | `c820e9fa85783178b736f0d1445b5deb8f076ad3` | `scripts/verification/council/examples/` and README |

Earlier contract pins `fb516678`, `ec0adaf9`, `8190d326` and `c8546634` are
ancestors of the T199 commit and are read for the revision comparisons.

## Run from the Council root

Use Python 3.10+, `jsonschema` 4.18+ and Git. Make the two commits available
once. This is the only step that needs the network.

```sh
git fetch origin 8ad18e999d9be9c2419d7fef612f90dc0089385d c820e9fa85783178b736f0d1445b5deb8f076ad3
COUNCIL_COMPAT_REQUIRE=1 timeout 30s python3 -I -B -m unittest discover \
  -s scripts/verification/compatibility -p 'test_*.py' -v
```

Without `COUNCIL_COMPAT_REQUIRE=1` the suite **skips** when a commit or
`jsonschema` is missing, so a plain checkout of `main` stays green. A skip
is not a pass. The run takes about one second, fetches nothing and reads
Git objects with lazy fetch, prompts and replacement objects disabled.
The published `verify.py` and its three schemas are written to a private
directory (in `/dev/shm` when writable) that is removed afterwards. The
decoder tests also import the published `adapter.py`, `compare.py` and
`shadow.py` the same way, only to call the shadow request reader with Git
access replaced by a failing stub. No planner, recipe or Git inspection runs.

## What is covered

Existing tests already cover each side alone. T199 tests its own examples,
mock and 25 vectors. T214 optionally checks its plans against the plan
schema only. These tests add the crossing.

* **Pins.** The contract commit that T214 names serves the same three schema
  blobs as the published T199 tip. Every revision keeps the same URN,
  version constant, mandatory fields and closed field set.
* **Backward compatibility.** Every published T199 document that the current
  schemas accept is also accepted by the original `fb516678` schemas. The
  revision only narrowed v1. A reader still holding the original schema
  accepts seven-digit fractions, hour 24, second 60, a `passed` result with
  failure text and a `ready` decision with nothing reused. The published
  observer rejects each of them on adapter-shaped records.
* **Adapter plan.** The observer and its CLI accept the published ten-check
  plan byte for byte and return `requires_verification` with every check
  missing, with or without well-formed unauthenticated results.
* **Unknown versions.** Ten non-v1 `schema_version` values and six wire
  spellings are refused for plans, results and decisions. One such result
  invalidates the whole batch in either order. The adapter's local
  documents (`council.shadow.v1`, `council.pr5.v1`, deferral, inputs) are
  not readable as any v1 document.
* **Omitted mandatory fields.** Each of the 78 plan fields in the adapter
  plan, both exclusion fields, all 26 result fields including the six
  measured inputs and provenance, the three artifact fields and each
  decision field. Dropping or excluding any prerequisite check blocks.

## Wire decoding before validation

`test_decoder.py` feeds the same malformed bytes to both published sides.
A plain `json.loads` stands in for a reader that skips the published decoder.

| Input on the wire | T199 `decode` and CLI | T199 schema and observer after a plain parse | T214 shadow request reader |
| --- | --- | --- | --- |
| Version `1.0`, `1e0`, `10e-1`, `0.999999999999999999` | Refused, exit 2, no output | **Accepted as version 1** | Not applicable, no numeric version |
| Other floats, `NaN`, `Infinity`, `01` | Refused | Refused or not JSON | `NaN` refused |
| Duplicate field, equal or different, any depth | Refused | **Invisible, last value kept** | Refused, deferred before any Git read |
| Float in a result integer, duplicate result field | Whole batch invalidated | Invisible | Not applicable, reads no results |
| Contract token `1`, `1.0`, `null`, list, `council.shadow.v2` | Not a v1 document | Not a v1 document | Deferred, full catalogue kept |
| Float in an ignored T219 member | Refused | Not a v1 document | Tolerated, recorded as synthetic and unbound |

**The exact boundary is the T199 `decode` function.** Its duplicate-key and
float hooks are the only place either defect is caught. The schemas, graph
checks and `evaluate` cannot see them, because a parsed float equal to 1
satisfies the integer constant and a repeated key no longer exists. A
duplicate `required_checks` can shrink a plan from ten checks to one this
way. The outcome stays conservative in every tested case, since without
independent evidence nothing is reused. An integrator calling `evaluate`
from Python must still pass every plan and result through `decode` first.

On the adapter side the plan is emitted with integer versions and no
repeated keys, so it cannot produce either defect. Its one wire reader
rejects duplicates and constants and compares the contract token as an
exact string. It does not reject floats as such. Every field it reads is
type-checked, so a float there defers.

A sanitized summary of the runs is in [`../results/t424.json`](../results/t424.json).

## Limits

* Results use the published T199 example rebound to real adapter check IDs
  and fingerprints. T214 publishes no result or decision fixture and does
  not consume decisions, so that direction has no real consumer to test.
* The pinned adapter plan has no exclusions and no SHA-256 object IDs.
  Exclusions are exercised by moving its real last check.
* No trust provider exists on either side, so `ready` and authenticated
  `blocked` outcomes across the boundary are not reachable here.
* `compare.py` and `preflight.py` on the adapter side read local snapshot
  files, not Verification v1 documents. They are outside this boundary and
  were not exercised.
* The decoder findings describe the published commits. Nothing here changes
  either side.
