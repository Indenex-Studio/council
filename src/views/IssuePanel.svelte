<script lang="ts">
  import { autoClear } from "../lib/flash.svelte";
  import { app } from "../lib/state.svelte";
  import { projects, statusInfo } from "../lib/projects.svelte";
  import { api, type Board, type Card, type Issue, type Project } from "../lib/api.svelte";
  import { projectIssue } from "../lib/boardSelection";
  import Markdown from "../lib/Markdown.svelte";

  let { project, card, board, onclose, onmove, onchanged }: { project: Project; card: Card; board: Board | null; onclose: () => void; onmove: (id: string, col: string) => Promise<void>; onchanged: () => void } = $props();

  let issue = $state<Issue | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let busy = $state<string | null>(null);
  let comment = $state("");
  let label = $state("");
  let note = $state("");
  const sameRepo = $derived(projectIssue(card, project.github_repo));
  const threads = $derived((projects.threads[project.id] ?? []).filter((t) => sameRepo && !!card.number && t.issue === card.number));

  $effect(() => {
    issue = null;
    err = null;
    if (card.number && card.kind === "issue" && sameRepo) {
      api.githubIssue(project.id, card.number).then((i) => (issue = i)).catch((e) => (err = String(e)));
    }
  });

  async function act(what: string, f: () => Promise<unknown>) {
    busy = what;
    err = null;
    try {
      await f();
      if (card.number && sameRepo) issue = await api.githubIssue(project.id, card.number);
      onchanged();
    } catch (e) {
      err = String(e);
    } finally {
      busy = null;
    }
  }
  async function move(col: string) {
    busy = "move";
    try {
      await onmove(card.id, col);
    } catch (e) {
      err = String(e);
    } finally {
      busy = null;
    }
  }
</script>

<div class="panel">
  <div class="row head">
    <strong class="grow">{card.number ? `#${card.number} ` : ""}{card.title}</strong>
    {#if card.url}<button class="ghost small" onclick={() => api.openGithub(card.url!)}>Open on GitHub ↗</button>{/if}
    <button class="ghost" onclick={onclose} aria-label="Close">×</button>
  </div>
  {#if board?.columns.length}
    <div class="row small">
      Status
      <select value={card.status ?? ""} onchange={(e) => move(e.currentTarget.value)} disabled={busy !== null} aria-label="Status">
        {#if !card.status}<option value="">No status</option>{/if}
        {#each board.columns as c (c.id)}<option value={c.name}>{c.name}</option>{/each}
      </select>
      {#if card.repo && !sameRepo}<span class="muted">· {card.repo}</span>{/if}
    </div>
  {/if}

  {#if threads.length}
    <div class="small">
      {#each threads as t (t.id)}
        <button class="ghost link" onclick={() => (app.view = { kind: "thread", id: t.id, projectId: project.id })}><span class="dot {statusInfo[t.status]?.dot}"></span> Council thread {t.number}: {t.title} ({statusInfo[t.status]?.label})</button>
      {/each}
    </div>
  {/if}

  {#if err}<div class="error-box small">{err}</div>{/if}

  {#if issue}
    <div class="chips small">
      {#each issue.labels as l (l)}<span class="chip">{l} <button class="x" title="Remove label" onclick={() => act("label", () => api.githubIssueUpdate(project.id, issue!.number, { remove_labels: [l] }))}>×</button></span>{/each}
      <input type="text" class="lab" placeholder="+ label" bind:value={label} onkeydown={(e) => e.key === "Enter" && label.trim() && act("label", async () => { await api.githubIssueUpdate(project.id, issue!.number, { add_labels: [label.trim()] }); label = ""; })} aria-label="Add label" />
    </div>
    <div class="small muted row">
      Assigned: {issue.assignees.join(", ") || "nobody"}
      <button class="ghost small" onclick={() => act("assign", () => api.githubIssueUpdate(project.id, issue!.number, { add_assignees: ["@me"] }))}>Assign me</button>
      {#if issue.assignees.length}<button class="ghost small" onclick={() => act("assign", () => api.githubIssueUpdate(project.id, issue!.number, { remove_assignees: issue!.assignees }))}>Unassign</button>{/if}
    </div>
    <div class="body"><Markdown text={issue.body || "_No description._"} /></div>
    {#each issue.comments as c, i (i)}
      <div class="comment"><div class="small muted">{c.author} · {new Date(c.created_at).toLocaleString()}</div><Markdown text={c.body} /></div>
    {/each}
    <textarea rows="3" bind:value={comment} placeholder="Comment on GitHub…" aria-label="Comment"></textarea>
    <div class="row">
      <span class="grow"></span>
      <button disabled={!comment.trim() || busy !== null} onclick={() => act("comment", async () => { await api.githubIssueUpdate(project.id, issue!.number, { comment }); comment = ""; })}>Comment</button>
    </div>

    <h3>Work on it in Council</h3>
    {#if issue.labels.some((l) => l.toLowerCase() === "claimed")}<p class="small muted">This issue is claimed already.</p>{/if}
    <textarea rows="2" bind:value={note} placeholder="Notes for the coordinator (optional)" aria-label="Notes"></textarea>
    <div class="row wrap">
      <button class="primary" disabled={!project.coordinator_account_id || busy !== null} title={project.coordinator_account_id ? "" : "Pick a coordinator in the project chat first"} onclick={() => act("give", async () => { await api.fromIssue(project.id, issue!.number, note); app.view = { kind: "project", id: project.id, section: "chat" }; })}>Give to the coordinator</button>
      <button onclick={() => (app.view = { kind: "project", id: project.id, section: "new_thread", issue: issue!.number })}>Start a worker on it</button>
    </div>
  {:else if card.kind === "draft"}
    <p class="small muted">A draft item on the board (no issue yet).</p>
  {:else if !sameRepo}
    <p class="small muted">Open this item on GitHub to see its details.</p>
  {:else if !err}
    <p class="small muted">Loading…</p>
  {/if}
</div>

<style>
  .panel { display: flex; flex-direction: column; gap: 8px; height: 100%; overflow: auto; padding: 12px 14px; }
  .head { gap: 6px; }
  .chips { display: flex; flex-wrap: wrap; gap: 4px; align-items: center; }
  .chip { border: 1px solid var(--border); border-radius: 999px; padding: 0 4px 0 8px; }
  .x { border: none; background: none; padding: 0 2px; }
  .lab { width: 110px; padding: 1px 6px; }
  .body { border-top: 1px solid var(--border); padding-top: 8px; }
  .comment { border-left: 3px solid var(--border); padding-left: 10px; }
  .link { padding: 2px 0; display: flex; gap: 6px; align-items: center; color: var(--accent); }
  h3 { font-size: 14px; margin: 12px 0 0; }
  select { width: auto; padding: 2px 6px; }
  .wrap { flex-wrap: wrap; }
</style>
