# PR #4 and T208 verification fixture

This fixture reconstructs the combined application source from the pinned T208 commit. The manifest records both Studio inputs, the common base, the T184 selector reference and the expected Git tree. The patch already includes the PR #4 changes and their resolutions. The candidate excludes T221, T198 enrollment and T226.

## Reconstruct offline

Run this Bash block at the root of a checkout containing this directory and the pinned T208 commit. It uses a fresh index and exports into a new RAM directory. The checkout, its index and all refs stay unchanged. The fixture files are outside the reconstructed tree.

```bash
(
  set -eu
  fixture=scripts/verification/integration-candidate
  base=a9df37bc431aa19351099d81f505859add44f72c
  expected=385db68ae4b73be71bec5010d9935b480f521e1c
  scratch=$(mktemp -d /dev/shm/council-candidate.XXXXXXXX)
  export GIT_INDEX_FILE="$scratch/index"
  export GIT_ALTERNATE_OBJECT_DIRECTORIES="$(git rev-parse --path-format=absolute --git-path objects)"
  export GIT_OBJECT_DIRECTORY="$scratch/objects"
  mkdir "$GIT_OBJECT_DIRECTORY" "$scratch/source"
  git read-tree "$base"
  git apply --cached --whitespace=error-all "$fixture/combined.patch"
  tree=$(git write-tree)
  printf 'Candidate tree %s\n' "$tree"
  test "$tree" = "$expected"
  git diff --check "$base" "$tree"
  git checkout-index --all --prefix="$scratch/source/"
  printf 'Source directory %s/source\n' "$scratch"
)
```

The export includes the executable modes of the fake transports. Use an approved executable scratch location for tests if the RAM mount disallows execution. Remove the temporary directory after verification.

## Test selection

`selectors.txt` lists the 13 exact offline libtest names from T184 in integrated mode, one per line. Use a binary built from the verified tree. A standalone PR #4 binary cannot exercise the combined dispatch paths. The additional fixture regression `projects::tests::codex_send_id_owns_one_fifo_row_and_one_wake` checks that a repeated transport request never creates a second prompt or wakes a replacement monitor. Run it separately from the 13 selectors.
