<script lang="ts">
  // How often Council loses Codex, for whom and in which version, and whether an answer still came.
  import type { CodexHealth } from "../api.svelte";
  import { ago } from "../dashboardLayout";
  let { codex, now, open }: { codex: CodexHealth; now: number; open: (projectId: string, id: string) => void } = $props();

  const names = { coordinator: "Coordinators", lead: "Leads", worker: "Workers", reviewer: "Reviewers" };
  const one = { coordinator: "Coordinator", lead: "Lead", worker: "Worker", reviewer: "Reviewer" };
  const share = (g: CodexHealth["groups"][number]) => {
    const pct = (g.lost / g.sessions) * 100;
    return `${pct > 0 && pct < 1 ? "under 1" : Math.round(pct)}%`;
  };
</script>

<h3>Codex connection</h3>
{#if codex.groups.length}
  <div class="wrap">
    <table aria-label="Codex connection">
      <thead><tr><th scope="col">Sessions</th><th scope="col">Council version</th><th scope="col">Total</th><th scope="col">Lost connection</th><th scope="col">Answered later</th></tr></thead>
      <tbody>
        {#each codex.groups as g (JSON.stringify([g.version, g.codex, g.role, g.cloud]))}
          <tr>
            <th scope="row">{names[g.role]}<div class="small muted">{g.cloud ? "in the cloud" : "on this computer"}</div></th>
            <td>{g.version ?? "Earlier"}{#if g.codex}<div class="small muted">Codex {g.codex}</div>{/if}</td>
            <td>{g.sessions}</td>
            <td class:warn={g.lost > 0}>{g.lost}{#if g.lost}{" "}({share(g)}){/if}</td>
            <td>{#if g.lost}{g.answered} of {g.lost}{:else}<span class="small muted">None lost</span>{/if}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  <p class="small muted">A session that lost its connection may still have finished at Codex. "Answered later" counts those whose answer reached Council after all.</p>
{:else}
  <p class="small muted">No Codex sessions yet.</p>
{/if}

{#if codex.recent.length}
  <details>
    <summary class="small">Latest lost connections</summary>
    <ul class="small">
      {#each codex.recent as l, i (i)}
        <li>
          <button class="ghost link small" onclick={() => open(l.project_id, l.thread_id)}>T{l.number}</button>
          {one[l.role]}, {ago(now - l.at)} ago. {l.why}{#if l.ran_ms != null}, after {ago(l.ran_ms)}{/if}{#if l.silent_ms != null}, with nothing heard for {ago(l.silent_ms)}{/if}.
          <span class="muted">{l.answered ? "Answered later." : "No answer yet."}</span>
        </li>
      {/each}
    </ul>
  </details>
{/if}

<style>
  h3 { font-size: 14px; margin: 18px 0 6px; font-weight: 600; }
  p { margin: 6px 0; }
  .warn { color: var(--warn); }
  .wrap { overflow: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; font-variant-numeric: tabular-nums; }
  th { text-align: left; font-weight: 500; }
  thead th { color: var(--muted); font-size: 12px; white-space: nowrap; }
  th, td { padding: 6px 8px; border-bottom: 1px solid var(--border); vertical-align: top; }
  .link { padding: 0; color: var(--accent); }
  ul { margin: 6px 0 0; padding-left: 18px; }
  li { margin: 4px 0; }
</style>
