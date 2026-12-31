# Local leads

A lead is a session on your computer that runs one deliverable through cloud workers. It starts the
cloud worker, answers its questions, checks the result against the task and reports to the coordinator.
The cloud workers do the writing, building and testing, so your computer does very little. The rules are
enforced in `projects/leads.rs` and `mcp/tools.rs`. Prompts only explain them.

## The setting

**Settings → Workers → Local leads**, on by default. It needs **One owner**, **Handoffs**, **GitHub features** and
a project on GitHub. A lead's workers run in the cloud, so it also needs **Cloud first**, or a project
whose own Claude or Codex workers run in the cloud. Without all of these the coordinator isn't told about
leads and can't start one.

The coordinator may start a lead for work that needs steering over several turns
(`spawn_worker` with `lead: true`). Ordinary work still goes straight to a worker.

A lead's turns count toward the usage of its account, on top of its cloud workers'. While it waits it has
no turn and takes no worker slot.

## What a lead can and can't do

| It can | It can't |
| --- | --- |
| Read the repository, project files, Knowledge, GitHub and, if web research is on, the web | Edit, commit, push, build or test |
| Start cloud workers for its one deliverable, at most six in all | Start anything on a computer, a second deliverable, or a review |
| Message and read the workers it started | See or message any other worker |
| Report to the coordinator | Hand in, review, settle a part, hold or open a pull request, or mark work done |

- **The cloud worker stays the owner.** The first worker a lead starts owns the deliverable
  ([one-owner.md](one-owner.md)): it alone holds the branch, hands in commits and makes corrections. Any
  further one is a part, with the usual conditions. The lead is never enrolled as an owner.
- **It has its own kind of access** (`mcp::Owner::Lead`), not the coordinator's. Every start and message
  goes through the same checks as the coordinator's: files, parts, limits, holds and Pause project.
- **You can still hold the pull request**, when the lead starts or later. A hold belongs to the lead's work,
  so the worker that owns it starts on hold, and it doesn't matter which of the two the coordinator names.
- **It stays read-only under Everything** (`auto_approve = "all"`). Council declines a lead's request to
  run anything that isn't a plain read. It gets none of your own MCP tools or account connectors.
- **One request, one worker.** Each start carries a name (`request_id`). A lead that was restarted and
  asks again gets the same worker back. Its instructions list the workers it already has.
- **Its workers run on Claude's web** when the project's Claude workers do and your routing rules
  allow it, or when there is no Codex account. Otherwise they go to Codex cloud, unless its task names
  a provider. A web session can't act on a risk, so the work runs on the account's defaults. Critical
  work is refused there, and the lead has to say so instead of lowering the risk.

## Who hears what

Council does the waiting. A lead ends its turn and costs nothing until Council wakes it. If its process
is gone by then, starting it again waits for a free local worker slot.

| What happens | Who hears it |
| --- | --- |
| A worker asks a question, or stops without saying it is ready | The lead. A Codex task has no check-ins, so its lead gets what it said when a turn ends without a new result |
| A review fails | The owner gets the findings, as always |
| The deliverable passes review | The coordinator, as always, and the lead, which then reports |
| A launch fails, a session goes silent, a review is lost | The coordinator: only it has the tools to settle that |
| A Codex task answers something you or the coordinator wrote to it | The coordinator |
| The lead ends its turn to wait | Nobody |
| The lead needs something (`FOR_COORDINATOR:` line), or leaves a question unanswered | The coordinator |

When all its workers are done and it has reported, Council marks the lead done and passes the report on.
If you stop a lead, or it fails, its workers go on and the coordinator hears everything about them.
That includes a question the lead got but hadn't answered. The same goes while Handoffs is off.
Council doesn't start a stopped lead again by itself, except after Pause project or, with "Resume the
workers" on, after a restart.

## Turning it off

New leads are refused. A lead that already runs finishes its work. Its tables (`leads`, `lead_turns`,
`lead_workers`) are additive, and an older Council ignores them: it shows a lead as a read-only worker.
