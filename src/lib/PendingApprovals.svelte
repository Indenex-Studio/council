<script lang="ts">
  // Every open command request from this project's local workers, with one
  // "Approve selected". The parent keys this component by project.
  import { onMount, untrack } from "svelte";
  import { api } from "./api.svelte";
  import { app } from "./state.svelte";
  import { projects } from "./projects.svelte";
  import { observeThreads } from "./timeline.svelte";
  import { PAGE } from "./historyCache";
  import { changed, openRequests, waiting, type PendingApproval } from "./pendingApprovals";
  import BackendMark from "./BackendMark.svelte";

  let { projectId: id }: { projectId: string } = $props();
  const projectId = untrack(() => id);

  type Outcome = { state: "approved" | "skipped" | "failed" | "unconfirmed"; text: string };
  let list = $state.raw<PendingApproval[]>([]);
  let other = $state(0);
  let unread = $state.raw<string[]>([]);
  let selected = $state.raw<ReadonlySet<string>>(new Set());
  // Item IDs handed to the backend. Never offer to send those again here.
  let sent = $state.raw<ReadonlySet<string>>(new Set());
  let results = $state.raw<(Outcome & { p: PendingApproval })[]>([]);
  let busy = $state(false);
  const selectable = $derived(list.filter(p => !sent.has(p.itemId)));
  const picked = $derived(selectable.filter(p => selected.has(p.key)));
  const approved = $derived(results.filter(r => r.state === "approved").length);

  let active = true;
  let reading = false;
  let again = false;
  async function refresh() {
    if (reading) {
      again = true;
      return;
    }
    reading = true;
    try {
      do {
        again = false;
        const rows = projects.workers.filter(w => waiting(w.thread, w.running, projectId));
        const reads = await Promise.all(rows.map(async row => {
          try {
            return { row, found: openRequests(row, await api.threadGet(row.thread.id, PAGE), projectId) };
          } catch {
            return { row, found: null };
          }
        }));
        if (!active) return;
        list = reads.flatMap(r => r.found?.list ?? []);
        other = reads.reduce((n, r) => n + (r.found?.other ?? 0), 0);
        unread = reads.filter(r => !r.found).map(r => `${r.row.thread.number}. ${r.row.thread.title}`);
        // A request that went away takes its selection with it. New ones start unselected.
        const keys = new Set(list.map(p => p.key));
        selected = new Set([...selected].filter(k => keys.has(k)));
      } while (again);
    } finally {
      reading = false;
    }
  }

  const watch = $derived(JSON.stringify(projects.workers.filter(w => waiting(w.thread, w.running, projectId))
    .map(w => [w.thread.id, w.thread.generation, w.thread.account_id])));
  $effect(() => {
    void watch;
    untrack(() => void refresh());
  });

  // What became of the requests this batch is answering.
  const closed = new Map<string, string>();
  let wake = () => {};
  onMount(() => {
    const stop = observeThreads(e => {
      if ((e.kind !== "item" && e.kind !== "item_updated") || e.item.kind !== "approval" || e.item.thread_id !== e.thread_id) return;
      if (!projects.workers.some(w => w.thread.id === e.thread_id && w.thread.project_id === projectId)) return;
      if (busy && e.item.status && e.item.status !== "open") {
        closed.set(e.item.id, e.item.status);
        wake();
      }
      void refresh();
    });
    return () => {
      active = false;
      stop();
      wake();
    };
  });

  function toggle({ key, itemId }: PendingApproval, on: boolean) {
    if (busy || sent.has(itemId)) return;
    const next = new Set(selected);
    if (on) next.add(key);
    else next.delete(key);
    selected = next;
  }

  // A one-time copy of what is on screen now, never a mode: a request that
  // arrives later stays unselected.
  function selectShown() {
    if (!busy) selected = new Set(selectable.map(p => p.key));
  }

  // The command only queues the answer. The worker reports whether it used it.
  async function outcome(p: PendingApproval): Promise<string | undefined> {
    for (const last of [false, true]) {
      if (closed.has(p.itemId)) break;
      try {
        const item = (await api.threadGet(p.threadId, PAGE)).items.find(i => i.id === p.itemId);
        if (item?.status && item.status !== "open") return item.status;
      } catch { /* The answer was sent; an unreadable result stays unconfirmed. */ }
      if (last || !active || closed.has(p.itemId)) break;
      await new Promise<void>(resolve => {
        const timer = setTimeout(resolve, 1500);
        wake = () => { clearTimeout(timer); resolve(); };
      });
    }
    return closed.get(p.itemId);
  }

  async function answer(p: PendingApproval): Promise<Outcome | undefined> {
    let why: string | null;
    try {
      why = changed(p, await api.threadGet(p.threadId, PAGE));
    } catch (e) {
      why = `it couldn't be checked (${e})`;
    }
    if (!active) return;
    if (why) return { state: "skipped", text: `Skipped: ${why}. Nothing was sent.` };
    sent = new Set([...sent, p.itemId]);
    try {
      await api.threadAnswer(p.threadId, p.itemId, true, false);
    } catch (e) {
      return { state: "failed", text: `Failed: ${e}. Council won't send it again; check the worker.` };
    }
    const status = await outcome(p);
    if (status === "approved") return { state: "approved", text: "Approved" };
    if (status) return { state: "failed", text: status === "approved_for_thread" ? "Already approved for that thread" : `Not approved: the request is ${status}` };
    return { state: "unconfirmed", text: "Sent, but the worker hasn't confirmed it. Check the worker." };
  }

  async function approve() {
    if (busy) return;
    // Exactly these requests, whatever arrives while they are being answered.
    const batch = picked.slice();
    if (!batch.length) return;
    busy = true;
    results = [];
    closed.clear();
    try {
      for (const p of batch) {
        const result = await answer(p);
        if (!active) return;
        if (result) results = [...results, { ...result, p }];
      }
    } finally {
      busy = false;
      selected = new Set();
      if (active) void refresh();
    }
  }
</script>

{#if list.length || other || unread.length || results.length || busy}
  <section class="pending card" aria-label="Pending approvals">
    <div class="row">
      <strong class="grow">Pending approvals</strong>
      {#if list.length}<button class="ghost small" disabled={busy || picked.length === selectable.length} onclick={selectShown} title="Select the requests listed now. Later ones stay unselected.">Select all shown</button>{/if}
    </div>
    {#each list as p (p.key)}
      <div class="req" class:on={selected.has(p.key)} data-request={p.itemId}>
        <label class="row">
          <input type="checkbox" checked={selected.has(p.key)} disabled={busy || sent.has(p.itemId)} onchange={(e) => toggle(p, e.currentTarget.checked)} />
          <BackendMark kind={p.backend} size={14} />
          <strong class="grow name">{p.number}. {p.title}</strong>
        </label>
        <div class="small muted who">{p.account}{p.branch ? ` · ${p.branch}` : ""}{p.worktree?.startsWith("@") ? ` · on ${p.worktree.slice(1).split(":")[0]}` : ""}</div>
        {#if p.reason && p.reason !== p.command}<div class="small">{p.reason}</div>{/if}
        <pre class="io">{p.command}</pre>
        {#if p.details}<pre class="io">{p.details}</pre>{/if}
        <div class="row small">
          <span class="grow muted">{sent.has(p.itemId) ? "Answer sent" : ""}</span>
          <button class="ghost small" onclick={() => (app.view = { kind: "thread", id: p.threadId, projectId })}>Open worker</button>
        </div>
      </div>
    {/each}
    {#if list.length || busy}
      <div class="row">
        <span class="grow small muted" data-selection>{busy ? "Approving… Leaving this project or hiding this pane stops the rest." : `${picked.length} of ${selectable.length} selected. Each is approved once.`}</span>
        <button class="primary" disabled={busy || !picked.length} onclick={approve}>Approve selected{picked.length ? ` (${picked.length})` : ""}</button>
      </div>
    {/if}
    {#if other}<div class="small muted">{other} other {other === 1 ? "request needs" : "requests need"} individual review. Open the waiting worker to answer.</div>{/if}
    {#each unread as name, i (i)}<div class="small warn-text">Couldn't read the requests of {name}. Open that worker to answer.</div>{/each}
    {#if results.length}
      <div class="results small" aria-live="polite">
        <div class="row"><strong class="grow">{approved} of {results.length} approved</strong>{#if !busy}<button class="ghost small" onclick={() => (results = [])}>Dismiss</button>{/if}</div>
        {#each results as r (r.p.key)}
          <div class="result {r.state}" data-result={r.p.itemId}><span class="muted">{r.p.number}. {r.p.title}</span> <span class="mono">{r.p.command}</span><div>{r.text}</div></div>
        {/each}
      </div>
    {/if}
  </section>
{/if}

<style>
  .pending { display: flex; flex-direction: column; gap: 8px; padding: 10px 12px; margin-bottom: 10px; border-color: var(--warn); }
  .req { display: flex; flex-direction: column; gap: 4px; border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; }
  .req.on { border-color: var(--accent); }
  .name, .who { overflow-wrap: anywhere; }
  .io { margin: 0; padding: 6px 8px; background: var(--code-bg); font-family: var(--mono); font-size: 12px; white-space: pre-wrap; overflow-wrap: anywhere; max-height: 360px; overflow: auto; border-radius: 6px; }
  .results { display: flex; flex-direction: column; gap: 6px; }
  .result { border-left: 3px solid var(--warn); padding-left: 8px; overflow-wrap: anywhere; }
  .result.approved { border-left-color: var(--ok); }
  .result.failed { border-left-color: var(--bad); }
  .warn-text { color: var(--warn); }
</style>
