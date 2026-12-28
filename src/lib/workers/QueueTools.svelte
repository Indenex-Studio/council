<script lang="ts">
  import { api, type OrchestrationDashboard, type StaleTask } from "../api.svelte";
  import { ago } from "../dashboardLayout";
  import WorkerIcon from "./WorkerIcon.svelte";
  import { launched, type WorkItem } from "./work";

  let { data, byId, stale, reload, open }: {
    data: OrchestrationDashboard; byId: Map<string, WorkItem>; stale: boolean;
    reload: () => Promise<void>; open: (id: string) => void;
  } = $props();
  let choices = $state.raw<StaleTask[]>([]);
  let picked = $state.raw(new Set<string>());
  let offset = $state(0);
  let busy = $state(false);
  let note = $state("");
  const page = $derived(choices.slice(offset, offset + 12));
  const s = $derived(data.summary);
  // The summary goes by the thread alone, so it also counts launches that were
  // handed over and never confirmed. Those neither wait nor can be started.
  const ready = $derived(data.tasks.filter(t => t.stage === "ready" && !launched(t)));
  const idle = $derived(Math.min(ready.filter(t => !t.cloud).length, s.free_slots) + ready.filter(t => t.cloud).length);
  const oldest = $derived(Math.max(...ready.map(t => t.ready_since ?? Infinity).map(at => data.generated_at - at)));
  const approvals = (v: string) => v === "all" ? "Everything" : v === "reads" ? "Reads" : v === "none" ? "Nothing" : v;

  async function reviewStale() {
    if (busy || stale) return;
    note = "";
    busy = true;
    try {
      choices = await api.orchestrationStale(data.project_id);
      offset = 0;
      picked = new Set();
      if (!choices.length) note = "Nothing looks stale right now.";
    } catch (e) {
      note = String(e);
    } finally {
      busy = false;
    }
  }
  function pick(items: StaleTask[], on: boolean) {
    const next = new Set(picked);
    for (const item of items) on ? next.add(item.id) : next.delete(item.id);
    picked = next;
  }
  async function archivePicked() {
    if (busy || stale || !picked.size) return;
    busy = true;
    try {
      const out = await api.orchestrationArchive(data.project_id, [...picked]);
      note = "Archived " + out.archived.length + ". " +
        (out.skipped.length ? out.skipped.length + " skipped (" + [...new Set(out.skipped.map(([, why]) => why))].join(", ") + "). " : "") +
        "Nothing was deleted. Restore tasks under Archived.";
      choices = [];
      await reload();
    } catch (e) {
      note = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="row tools">
  <span class="row muted"><WorkerIcon name="shield" size={16} />Approvals · {approvals(data.auto_approve)}</span>
  <button class="row ghost" disabled={busy || stale} onclick={reviewStale}>
    <WorkerIcon name="archive" size={16} />Review stale tasks…
  </button>
</div>
{#if note}<p role="status">{note}</p>{/if}
{#if choices.length}
  <section class="card" aria-label="Stale tasks">
    <strong>Review {choices.length} stale tasks</strong>
    <p>Archiving hides tasks from the queue and threads. Council stops handling them. History, branches and pull requests stay intact.</p>
    <div class="row">
      <button disabled={busy} onclick={() => pick(page, true)}>Select page</button>
      <button disabled={busy} onclick={() => picked = new Set()}>Select none</button>
      {#if choices.length > 12}
        <span>{offset + 1}–{offset + page.length} of {choices.length}</span>
        <button disabled={!offset} onclick={() => offset -= 12}>Previous</button>
        <button disabled={offset + page.length >= choices.length} onclick={() => offset += 12}>Next</button>
      {/if}
    </div>
    {#each page as c (c.id)}
      <label class="row">
        <input type="checkbox" checked={picked.has(c.id)} disabled={busy} onchange={e => pick([c], e.currentTarget.checked)} />
        <span>T{c.number} {c.title} · {c.reason}{c.pr_url ? " · has a pull request" : ""}
          {#if c.dependents.length} · {c.dependents.length} dependent tasks will stay blocked{/if}
        </span>
      </label>
    {/each}
    <div class="row">
      <button class="primary" disabled={busy || stale || !picked.size} onclick={archivePicked}>Archive {picked.size}</button>
      <button disabled={busy} onclick={() => choices = []}>Cancel</button>
    </div>
  </section>
{/if}

<details>
  <summary>Queue details and automatic handoffs</summary>
  <p>{idle} ready but not started{#if oldest >= 0} · oldest waiting {ago(oldest)}{/if}
    · {s.stages.done ?? 0} of {s.total} done · {s.archived} archived</p>
  <p>Reviews · {s.reviews_passed} passed · {s.reviews_failed} failed · {s.awaiting_correction} correcting · {s.retries} retries</p>
  {#if data.seats.length}<p>Recorded seats · {data.seats.map(x => x.kind + " " + x.status).join(" · ")}</p>{/if}
  {#each data.actions.slice(0, 15) as a}
    {@const owner = byId.get(a.thread_id)}
    <div class="row action">
      <span class="muted">{new Date(a.at).toLocaleString()}</span>
      <strong>{a.action}</strong>
      {#if owner}<button class="ghost" onclick={() => open(a.thread_id)}>T{owner.number} {owner.title}</button>
      {:else}Task unavailable{/if}
      <code>{a.sha.slice(0, 7)}</code>{a.detail ?? ""}
    </div>
  {/each}
</details>

<style>
  .tools, section, details, p { font-size: .875em; }
  .tools { justify-content: space-between; border-top: 1px solid var(--border); padding-block: 8px; }
  .row { flex-wrap: wrap; }
  .ghost, summary { color: var(--accent); padding-inline: 0; cursor: pointer; }
  label, .action { padding: 10px 0; border-bottom: 1px solid var(--border); }
  label span { min-width: 0; flex: 1; }
  section > div { margin-block: 10px; }
  details { margin-top: 8px; }
</style>
