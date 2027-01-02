<script lang="ts">
  // Settings → Workers: the folders that ended workers left on this computer, and removing them.
  import { onDestroy, onMount } from "svelte";
  import { ask } from "./ask";
  import { api, isRemote, type WorktreeRow, type WorktreeSurvey } from "./api.svelte";

  let found = $state<WorktreeSurvey | null>(null);
  let err = $state<string | null>(null);
  let off = $state<Record<string, boolean>>({});
  let timer: ReturnType<typeof setTimeout> | undefined;
  let gone = false;

  const busy = $derived(found?.phase === "looking" || found?.phase === "removing");
  const free = $derived((found?.rows ?? []).filter(r => !r.keep).sort((a, b) => b.bytes - a.bytes));
  const picked = $derived(free.filter(r => !off[r.id]));
  const kept = $derived((found?.rows ?? []).filter(r => r.keep));
  const sum = (rows: WorktreeRow[]) => rows.reduce((n, r) => n + r.bytes, 0);
  const folders = (n: number) => `${n} ${n === 1 ? "folder" : "folders"}`;
  const size = (n: number) => n >= 1e9 ? `${(n / 1e9).toFixed(1)} GB` : `${Math.ceil(n / 1e6)} MB`;
  const GROUPS: [string, string][] = [
    ["unfinished", "Worker at work or waiting its turn"],
    ["waiting", "Waiting for your answer"],
    ["needed", "Still needed by other work, or open in a program"],
    ["recent", "Ended too recently"],
    ["uncommitted", "Uncommitted changes"],
    ["ignored", "Files that may be the only copy"],
    ["unmerged", "Work that isn't merged"],
    ["unclear", "Couldn't be checked"],
  ];
  const groups = $derived(GROUPS.map(([key, label]) => ({ key, label, rows: kept.filter(r => r.keep!.key === key) })).filter(g => g.rows.length));

  const open = $derived(free.filter(r => !r.done).length);

  async function follow(call: () => Promise<WorktreeSurvey>) {
    clearTimeout(timer);
    try {
      const now = await call();
      if (gone) return;
      found = now;
      err = null;
    } catch (e) {
      if (gone) return;
      err = String(e);
    }
    if (busy) timer = setTimeout(() => void follow(api.worktreesFound), 1000);
  }
  onMount(() => { if (!isRemote) void follow(api.worktreesFound); });
  onDestroy(() => { gone = true; clearTimeout(timer); });

  async function remove() {
    const ids = picked.map(r => r.id);
    if (!await ask(`Remove ${folders(ids.length)}?`, {
      ok: "Remove", danger: true,
      detail: `This frees about ${size(sum(picked))}. They hold no work that isn't in the project already. Workers, branches and history stay, and a worker that goes on gets its folder back. Build files and caches in them are deleted for good. Council checks each folder once more first.`,
    })) return;
    await follow(() => api.worktreesRemove(ids));
  }
</script>

{#if isRemote}
  <p class="small muted">To remove the folders that are there already, open Settings in Council on your computer.</p>
{:else}
  <div class="row small wrap">
    <button onclick={() => { off = {}; void follow(api.worktreesLook); }} disabled={busy}>{found?.phase ? "Look again" : "Look for folders to remove"}</button>
    <span class="muted" role="status">
      {#if found?.phase === "looking"}Looked at {found.done} of {found.total}. This can take some minutes. Nothing is removed.
      {:else if found?.phase === "removing"}Removing {found.done} of {found.total}…
      {:else if found?.phase === "removed"}Removed {folders(found.removed)}, which freed about {size(found.freed)}.
      {:else if !found?.phase}Shows what can go and what stays. Nothing is removed until you say so.{/if}
    </span>
  </div>
  {#if err || found?.error}<div class="error-box small" role="alert">{err ?? found?.error}</div>{/if}
  {#if found?.phase === "looked"}
    {#if free.length}
      <p class="small"><b>{folders(free.length)}</b> can go, about {size(sum(free))}. None holds work that isn't in the project already.{#if open} {open === 1 ? "One worker isn't" : `${open} workers aren't`} marked done: if you go on with {open === 1 ? "it" : "one"}, Council makes the folder again.{/if}</p>
      <ul class="free small">
        {#each free as r (r.id)}
          <li><label><input type="checkbox" checked={!off[r.id]} onchange={e => (off[r.id] = !e.currentTarget.checked)} />
            <span class="name">T{r.number} {r.title}</span><span class="muted">{r.project}{r.done ? "" : ", not done"}</span><span class="size">{size(r.bytes)}</span></label></li>
        {/each}
      </ul>
      <button class="danger" onclick={remove} disabled={!picked.length}>Remove {folders(picked.length)} ({size(sum(picked))})…</button>
    {:else}
      <p class="small">No folder can go right now.</p>
    {/if}
  {/if}
  {#if found && !busy && (groups.length || found.unknown)}
    <p class="small muted">These stay:</p>
    {#each groups as g (g.key)}
      <details class="small">
        <summary>{g.label}: {g.rows.length}</summary>
        <ul>{#each g.rows as r (r.id)}<li>T{r.number} {r.title} ({r.project}): {r.keep!.why}</li>{/each}</ul>
      </details>
    {/each}
    {#if found.unknown}<p class="small muted">{folders(found.unknown)} without a worker in Council. Council leaves {found.unknown === 1 ? "it" : "them"} alone.</p>{/if}
  {/if}
{/if}

<style>
  .wrap { flex-wrap: wrap; margin-top: 8px; }
  .free { list-style: none; margin: 6px 0 10px; padding: 0; max-height: 320px; overflow-y: auto; border: 1px solid var(--border); border-radius: var(--radius); }
  .free li + li { border-top: 1px solid var(--border); }
  .free label { display: flex; gap: 8px; align-items: center; padding: 6px 10px; }
  .name { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  .size { min-width: 5em; text-align: right; font-variant-numeric: tabular-nums; }
  details { margin: 4px 0; }
  summary { cursor: pointer; width: fit-content; }
  details ul { margin: 4px 0 8px; padding-left: 20px; overflow-wrap: anywhere; }
</style>
