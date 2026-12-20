# Automatic dispatch candidate

| Input | Git ID |
| --- | --- |
| T234 base commit | `3055e62015bcd7686d7fac1fcbf95819ca726515` |
| T208 delta base | `c81fa71ebee4474e4825c4aab193451416acbbfe` |
| T226 source commit | `4a28bde38bdede390808875a9717a19c0de8e65f` |
| Expected combined tree | `c46bd38ab20a608d1c5158728c94c022ec7a9212` |

Run `sha256sum -c SHA256SUMS` from this directory. Keep these files outside the target index. Load the exact T234 base into an isolated RAM index, then apply `dispatch.patch` once with `git apply --cached`. Compare `git write-tree` with the expected tree above.

The patch includes the T226 delta and its compatibility resolutions for T234. It leaves the separate T228 cutoff at `9f95917d` out of this candidate.

For shared offline verification, pass the ten lines in `selectors.txt` as individual Rust test filters in one invocation on the prepared headless target.
