# Review rounds

How a worker's commit gets reviewed, from the start of a reviewer to publication. The first part describes the flow at
`afa015e` (v0.1.69), before versioned reports. It is kept because reviews that were under way during the update
still finish that way.

## The flow before versioned reports

### Who starts a review

| Start | Code | Where the reviewer runs |
|---|---|---|
| Automatic, after a finished turn with commits | `autopilot::advance_worker` → `decide` → `start_reviews` → `start_reviewer` | Codex cloud, else Claude web, else this computer (`cloud_reviewer_accounts`, `web_reviewer_accounts`, `reviewer_accounts`) |
| Coordinator, `spawn_worker` with `review_of` | `mcp/tools.rs` | The same choice, through `placement`. The head is read before the launch and pinned with `pin_review_head` |
| Coordinator, `spawn_worker` with `permission_profile=read_only` and no `review_of` | `mcp/tools.rs` | This computer. Nothing links it to the worker until it records a verdict |
| Replacement of a lost review | `replace_lost`, `replace_asked_review` → `start_reviews` | Another provider first. Once per head |
| User, a read-only thread or the project's second seat | `commands.rs` → `start_configured`, `coordinator::seat` | This computer |
| User, the opt-in single-use handoff | `orchestration/review_host.rs` ([review-handoff.md](review-handoff.md)) | This computer, without Council's tools. It can't give a verdict |

### Who writes the brief

A reviewer is told two things: the general brief of its route, and its task.

| Text | Builder | Used by |
|---|---|---|
| General brief, local | `projects::brief` (read-only part) with `review::GITHUB_REVIEW` | Every local read-only thread, also when it is resumed |
| General brief, cloud | `cloud::review_brief` | Codex cloud and Claude web reviewers |
| How a web session hands in its report | `claude_cloud::review_rule` | Claude web, at launch and in every later message |
| Task, automatic, local | `autopilot::start_reviewer` | Autopilot |
| Task, automatic, cloud | `autopilot::start_cloud_reviewer` | Autopilot, both cloud providers |
| Task, coordinator | The coordinator's own text, plus one line with the exact commit | `spawn_worker` |
| Later messages | "You haven't given a verdict yet", "Council restarted while you were reviewing", `ASK_VERDICT` | Reminder, restart, lost connection |

All general briefs include the house rules (`house_rules`) and the project instructions. The automatic tasks contain the worker's task
as it was first given. None of them contain the user's later decisions, a list of what has to be checked, or the
form a finding has to have. "Summarize what you checked" is the only word on coverage.

### How a verdict comes in

1. **Local.** The reviewer calls `record_review` with the worker, `expected_sha`, `passed` and a summary. It can't say BLOCKED.
2. **Codex cloud.** After a completed turn `autopilot::cloud_verdict` reads the newest message. `cloud::parse_verdict` accepts
   only a last line `COUNCIL_VERDICT: PASS|FAIL|BLOCKED <sha>`.
3. **Claude web.** `read_web_report` takes the message of the commit at the head of the reviewer's own branch, if it is signed with the
   reviewer's `Council-Done` line. From there it is the Codex path.

A cloud verdict counts only for the commit the reviewer was started on. All three end in `mcp::tools::record_verdict`, which refuses a
reviewer that is the author, was assigned to another worker, or breaks the provider rule. It reads the head again and requires it to be
`expected_sha`. For critical work it also requires `eligible_reviewer`. It then adds a `review` entry to the worker's timeline (`commit`,
`expected_sha`, `by_thread`, `by_account`, `by_backend`, `branch`). A cloud summary is cut to 4,000 characters.

Any summary is accepted. A pass that says "looks fine" counts as much as a full review.

BLOCKED adds no `review` entry. It is saved as a `blocked:<reviewer>` step, and the coordinator and the user are told once.

### Without a verdict

- An idle reviewer is reminded once and then retired as silent. A second silent reviewer escalates.
- A reviewer that a restart cut off is continued once.
- A cloud review whose stream was lost is asked for its verdict (`ask_lost_review`), then replaced once per head, then reported.
- The replacement starts from nothing. What the first reviewer found is lost.

### Corrections

`decide` looks at the latest verdict of each reviewer at the current head. A failure becomes one `correct` step for that head, with
the summaries of the failed reviews as the message. The number of `correct` steps, over all heads, is compared with the
task's `max_retries` (2 without one). Beyond it Council escalates. A reviewer that says nothing or is blocked costs the worker no correction.

### Handoff and publication

- Enough passes make a `done` step: one, or two from different accounts for critical work. `completion_gate` checks the evidence again
  before the worker is marked done.
- `publication::review_gate` requires the latest `review` entry to be a pass of the current branch and commit, not invalidated, plus
  `critical_verdicts` for critical work, and the user's visual sign-off when there is one or the work is visual. `Approval::check` and
  `publication_checkpoint` compare the same entries again just before publishing. Holds (`hold_pr`, `auto_publish::not_held`) come first.
- A failed verdict takes `cleared` off a pull request at that commit, even when it came too late to be recorded.

### Gaps this stage closes

1. A pass doesn't have to say what was checked.
2. A reviewer may stop at its first finding, so each round finds one more and costs a correction.
3. A failure can be too vague to act on, and still costs a correction.
4. The user's later decisions don't reach the reviewer, so allowed choices are reported as mistakes.
5. Findings have no identity. The same one comes back in other words.
6. A lost or incomplete review leaves nothing for the next one.
