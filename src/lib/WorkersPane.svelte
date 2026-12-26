<script lang="ts">
  import { app } from "./state.svelte";
  import { chat } from "./chat.svelte";
  import { projects, workerStatus, cloudListDetail, elapsed } from "./projects.svelte";
  import { byNeed, isFinished, isReviewer, reviewTitle } from "./reviewers";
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

  const KINDS = [["all", "All"], ["workers", "Workers"], ["reviewers", "Reviewers"]] as const;
  type Kind = (typeof KINDS)[number][0];
  let kind = $state<Kind>((() => { try { return KINDS.find(([k]) => k === localStorage.getItem("council.workerKind"))?.[0] ?? "all"; } catch { return "all"; } })());
  function show(k: Kind) {
    kind = k;
    try { localStorage.setItem("council.workerKind", k); } catch { /* not kept */ }
  }
  const openProject = $derived(app.view.kind === "project" ? app.view.id : app.view.kind === "thread" ? app.view.projectId : null);
  const numbers = $derived(new Map(projects.workers.map((w) => [w.thread.id, w.thread.number])));
  const sorted = $derived(projects.workers.map((w) => ({ w, review: isReviewer(w.thread), finished: isFinished(w) })).sort((a, b) => byNeed(a.w, b.w)));
  const shown = $derived(kind === "all" ? sorted : sorted.filter((r) => r.review === (kind === "reviewers")));
  // The open project's workers first. Selection only partitions the already sorted snapshot.
  const rows = $derived.by(() => {
    if (!openProject) return shown;
    const first: typeof shown = [], rest: typeof shown = [];
    for (const row of shown) (row.w.thread.project_id === openProject ? first : rest).push(row);
    return first.concat(rest);
  });
  const current = $derived(rows.filter((r) => !r.finished));
  const finished = $derived(rows.filter((r) => r.finished).sort((a, b) => +(b.w.thread.project_id === openProject) - +(a.w.thread.project_id === openProject) || (b.w.thread.updated_at ?? 0) - (a.w.thread.updated_at ?? 0)));
  const count = (k: Kind) => sorted.filter((r) => !r.finished && (k === "all" || r.review === (k === "reviewers"))).length;
  const activeThread = $derived(app.view.kind === "thread" ? app.view.id : null);
  let openFinished = $state<boolean | null>(null);
  const showFinished = $derived(openFinished ?? finished.some((r) => r.w.thread.id === activeThread));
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
{#snippet card({ w, review }: (typeof rows)[number])}
  {@const t = w.thread}
  {@const of = numbers.get(w.review_of ?? "")}
  {@const status = workerStatus(t, chat.now)}
  <button class="ghost wrow" class:on={activeThread === t.id} onclick={() => (app.view = { kind: "thread", id: t.id, projectId: t.project_id })}>
    <div class="row">
      <BackendMark kind={t.backend} size={14} />
      <span class="num">T{t.number}</span>
      <strong class="grow name">{t.cloud ? "☁ " : ""}{review ? reviewTitle(t.title) : t.title}</strong>
      {#if deviceOf(t.worktree_path)}<span class="devtag small" title="Runs on {deviceOf(t.worktree_path)}">{deviceOf(t.worktree_path)}</span>{/if}
      <span class="dot {status?.dot}" title={status?.label}></span>
    </div>
    <div class="row small muted meta">
      <span class="tag" class:review>{review ? "Reviewer" : "Worker"}{of ? ` of T${of}` : ""}</span>
      <span class="grow ell">{w.account_name}{openProject !== t.project_id ? ` · ${w.project_name}` : ""}</span>
      <span>{status?.label}{#if !isCodexHistory(t) && !t.cloud_monitor?.passive && t.started_at && t.status !== "done"}{" · "}{elapsed(t.started_at, chat.now)}{/if}</span>
    </div>
    {#if t.cloud && t.backend === "codex"}
      <div class="small muted act">{cloudListDetail(t, chat.now)}</div>
    {:else if t.last_activity}
      <div class="small muted ell act">{t.last_activity}</div>
    {/if}
    {#if t.branch}<div class="small mono ell br">{t.branch}</div>{/if}
  </button>
{/snippet}
{#if projects.workers.length === 0}
  <p class="muted small">No workers yet. Open a project and start a thread.</p>
{:else}
  <div class="row kinds" role="group" aria-label="Show">
    {#each KINDS as [k, label] (k)}
      <button class="ghost small kind" class:on={kind === k} aria-pressed={kind === k} onclick={() => show(k)}>{label} <span class="muted">{count(k)}</span></button>
    {/each}
  </div>
  <div class="rows">
    {#each current as r (r.w.thread.id)}{@render card(r)}{:else}<p class="muted small none">Nothing open here.</p>{/each}
    {#if finished.length}
      <button class="ghost small fin" aria-expanded={showFinished} onclick={() => (openFinished = !showFinished)}><span aria-hidden="true">{showFinished ? "▾" : "▸"}</span> Finished <span class="muted">{finished.length}</span></button>
      {#if showFinished}{#each finished as r (r.w.thread.id)}{@render card(r)}{/each}{/if}
    {/if}
  </div>
{/if}

<style>
  .rows { display: flex; flex-direction: column; gap: 6px; }
  .wrow { display: flex; flex-direction: column; gap: 2px; text-align: left; border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; width: 100%; }
  .wrow.on { border-color: var(--accent); background: var(--selected); }
  .kinds { gap: 4px; margin-bottom: 8px; }
  .kind { border: 1px solid var(--border); border-radius: 999px; padding: 2px 10px; }
  .kind.on { border-color: var(--accent); background: var(--selected); font-weight: 600; }
  .fin { text-align: left; padding: 4px 2px; }
  .none { margin: 4px 2px; }
  .num { color: var(--muted); font-weight: 600; font-variant-numeric: tabular-nums; }
  .tag { border: 1px solid var(--border); border-radius: 999px; padding: 0 7px; font-size: 11px; white-space: nowrap; }
  .tag.review { border-color: var(--accent); color: var(--accent); }
  .name { overflow: hidden; overflow-wrap: anywhere; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* A long state moves to its own line before it squeezes the account's name away. */
  .meta { flex-wrap: wrap; row-gap: 2px; }
  .meta .ell { flex: 1 0 auto; max-width: 100%; }
  .act { font-style: italic; }
  .br { color: var(--muted); font-size: 11.5px; }
  .whereto { gap: 6px; margin-bottom: 8px; }
  .whereto select { width: auto; padding: 2px 6px; }
  .devtag { border: 1px solid var(--border); border-radius: 999px; padding: 0 6px; color: var(--muted); font-size: 11px; }
</style>
