<script lang="ts">
  import { app } from "./state.svelte";
  import { chat } from "./chat.svelte";
  import { projects, workerStatus, cloudListDetail, elapsed } from "./projects.svelte";
  import BackendMark from "./BackendMark.svelte";
  import PendingApprovals from "./PendingApprovals.svelte";
  import { api, isRemote } from "./api.svelte";
  import { isCodexHistory } from "./codexHistory";

  const devices = $derived(app.settings?.devices ?? []);
  const where = $derived(app.settings?.default_device ?? "");
  async function setWhere(d: string) {
    try {
      await api.devicesDefault(d);
      await app.load();
    } catch (e) {
      app.error = String(e);
    }
  }
  const deviceOf = (wt: string | null | undefined) => (wt?.startsWith("@") ? wt.slice(1).split(":")[0] : null);

  // The open project's workers first; done ones last.
  const openProject = $derived(app.view.kind === "project" ? app.view.id : app.view.kind === "thread" ? app.view.projectId : null);
  const sorted = $derived(
    [...projects.workers].sort((a, b) => {
      const da = a.thread.status === "done" ? 1 : 0, db = b.thread.status === "done" ? 1 : 0;
      return da - db || (b.thread.updated_at ?? 0) - (a.thread.updated_at ?? 0);
    }),
  );
  // Selection only partitions the already sorted snapshot.
  const rows = $derived.by(() => {
    if (!openProject) return sorted;
    const first: typeof sorted = [], rest: typeof sorted = [];
    for (const row of sorted) (row.thread.project_id === openProject ? first : rest).push(row);
    return first.concat(rest);
  });
  const activeThread = $derived(app.view.kind === "thread" ? app.view.id : null);
</script>

{#if devices.length}
  <label class="row small whereto" title="Where new local workers run (the coordinator follows this too)">
    <span class="muted">New work on</span>
    <select value={where} onchange={(e) => setWhere(e.currentTarget.value)} aria-label="Where new local workers run">
      <option value="">this computer</option>
      {#each devices as d (d.name)}<option value={d.name}>{d.name}</option>{/each}
    </select>
  </label>
{/if}
{#if openProject && !isRemote}
  {#key openProject}<PendingApprovals projectId={openProject} />{/key}
{/if}
{#if rows.length === 0}
  <p class="muted small">No workers yet. Open a project and start a thread.</p>
{:else}
  <div class="rows">
    {#each rows as w (w.thread.id)}
      {@const t = w.thread}
      {@const status = workerStatus(t, chat.now)}
      <button class="ghost wrow" class:on={activeThread === t.id} onclick={() => (app.view = { kind: "thread", id: t.id, projectId: t.project_id })}>
        <div class="row">
          <BackendMark kind={t.backend} size={14} />
          <strong class="grow name">{t.cloud ? "☁ " : ""}{t.title}</strong>
          {#if deviceOf(t.worktree_path)}<span class="devtag small" title="Runs on {deviceOf(t.worktree_path)}">{deviceOf(t.worktree_path)}</span>{/if}
          <span class="dot {status?.dot}" title={status?.label}></span>
        </div>
        <div class="row small muted">
          <span class="grow ell">{w.account_name}{openProject !== t.project_id ? ` · ${w.project_name}` : ""}</span>
          <span>{status?.label}</span>
          {#if !isCodexHistory(t) && !t.cloud_monitor?.passive && t.started_at && t.status !== "done"}<span>· {elapsed(t.started_at, chat.now)}</span>{/if}
        </div>
        {#if t.cloud && t.backend === "codex"}
          <div class="small muted act">{cloudListDetail(t, chat.now)}</div>
        {:else if t.last_activity}
          <div class="small muted ell act">{t.last_activity}</div>
        {/if}
        {#if t.branch}<div class="small mono ell br">{t.branch}</div>{/if}
      </button>
    {/each}
  </div>
{/if}

<style>
  .rows { display: flex; flex-direction: column; gap: 6px; }
  .wrow { display: flex; flex-direction: column; gap: 2px; text-align: left; border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; width: 100%; }
  .wrow.on { border-color: var(--accent); background: var(--selected); }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .act { font-style: italic; }
  .br { color: var(--muted); font-size: 11.5px; }
  .whereto { gap: 6px; margin-bottom: 8px; }
  .whereto select { width: auto; padding: 2px 6px; }
  .devtag { border: 1px solid var(--border); border-radius: 999px; padding: 0 6px; color: var(--muted); font-size: 11px; }
</style>
