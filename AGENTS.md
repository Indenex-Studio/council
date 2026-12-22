# Working on Council

- GitHub Actions only builds. Prove changes in your cloud container with `python3 scripts/proof.py`
  (`--setup` once first; Codex cloud also needs `COUNCIL_PROOF_CLOUD=1`) and put the report it writes in
  the pull request. Details: [docs/proof.md](docs/proof.md).
- Reviewers run the proof again themselves, on the exact commit under review. Fail the review if it
  fails, can't run, or names another tree than the author's report.
- Never run the proof, builds or tests on the user's computers.
- Never change the user's Everything setting (`auto_approve = "all"`), and never release or restart
  Council unless the user asks.
