# Working on Council

- GitHub Actions only builds. Prove changes in your cloud container with `python3 scripts/proof.py`
  (`--setup` once first; Codex cloud also needs `COUNCIL_PROOF_CLOUD=1`) and put the report it writes in
  the pull request. Details: [docs/proof.md](docs/proof.md).
- After a fix, an author may run `python3 scripts/proof.py --retry` instead. It runs what failed and everything
  the fix can reach, and takes the rest only from this worker's own passes in the same container. Its report
  lists those apart, each with the commit it passed on: put it in the pull request as it is. A commit that
  changes the version, and `main` itself, run every check either way.
- If the connection drops during the proof, don't start over: `python3 scripts/proof.py --result` waits
  for the same run and shows its report.
- Reviewers run `python3 scripts/proof.py --check` before anything else, then the proof itself, on the
  exact commit under review. Fail the review if the proof fails or names another tree than the author's
  report. Never use `--retry` in a review, and never count a check that the author's report lists as not run
  again. If it can't run in your container (exit code 2), that is no finding against the commit: never
  pass it, and never fail it for that. End with `COUNCIL_VERDICT: BLOCKED <sha>` and list what is missing.
- Never run the proof, builds or tests on the user's computers.
- Never change the user's Everything setting (`auto_approve = "all"`), and never release or restart
  Council unless the user asks.
