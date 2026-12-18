<script lang="ts">
  import { app } from "./state.svelte";
  import { chat } from "./chat.svelte";
  import { projects, statusInfo, elapsed } from "./projects.svelte";
  import BackendMark from "./BackendMark.svelte";

  // The open project's workers first; done ones last.
  const openProject = $derived(app.view.kind === "project" ? app.view.id : app.view.kind === "thread" ? app.view.projectId : null);
  const rows = $derived(
    [...projects.workers].sort((a, b) => {
      const pa = a.thread.project_id === openProject ? 0 : 1, pb = b.thread.project_id === openProject ? 0 : 1;
      const da = a.thread.status === "done" ? 1 : 0, db = b.thread.status === "done" ? 1 : 0;
      return pa - pb || da - db || (b.thread.updated_at ?? 0) - (a.thread.updated_at ?? 0);
    }),
  );
</script>

{#if rows.length === 0}
  <p class="muted small">No workers yet. Open a project and start a thread.</p>
{:else}
  <div class="rows">
    {#each rows as w (w.thread.id)}
      {@const t = w.thread}
      <button class="ghost wrow" class:on={app.view.kind === "thread" && app.view.id === t.id} onclick={() => (app.view = { kind: "thread", id: t.id, projectId: t.project_id })}>
        <div class="row">
          <BackendMark kind={t.backend} size={14} />
          <strong class="grow name">{t.cloud ? "☁ " : ""}{t.title}</strong>
          <span class="dot {statusInfo[t.status]?.dot}" title={statusInfo[t.status]?.label}></span>
        </div>
        <div class="row small muted">
          <span class="grow ell">{w.account_name}{openProject !== t.project_id ? ` · ${w.project_name}` : ""}</span>
          <span>{statusInfo[t.status]?.label}</span>
          {#if t.started_at && t.status !== "done"}<span>· {elapsed(t.started_at, chat.now)}</span>{/if}
        </div>
        {#if t.last_activity}<div class="small muted ell act">{t.last_activity}</div>{/if}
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
</style>
