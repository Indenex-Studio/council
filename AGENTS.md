# Working on Council

- GitHub Actions only builds. Prove changes in your cloud container with `python3 scripts/proof.py`
  (`--setup` once first; Codex cloud also needs `COUNCIL_PROOF_CLOUD=1`) and put the report it writes in
  the pull request. Details: [docs/proof.md](docs/proof.md).
- If the connection drops during the proof, don't start over: `python3 scripts/proof.py --result` waits
  for the same run and shows its report.
- Reviewers run `python3 scripts/proof.py --check` before anything else, then the proof itself, on the
  exact commit under review. Fail the review if the proof fails or names another tree than the author's
  report. If it can't run in your container (exit code 2), that is no finding against the commit: never
  pass it, and never fail it for that. End with `COUNCIL_VERDICT: BLOCKED <sha>` and list what is missing.
- Never run the proof, builds or tests on the user's computers.
- Never change the user's Everything setting (`auto_approve = "all"`), and never release or restart
  Council unless the user asks.
- Before anything that can't be undone, `await ask(…)` from `src/lib/ask.ts`. Never use `window.confirm` or `alert`:
  in the desktop app they return a Promise at once, so nothing waits for the answer.
