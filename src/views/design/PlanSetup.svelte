<script lang="ts">
  // What the board still needs, or its settings: whether Council keeps it up to date, and which column each lane uses.
  import { untrack } from "svelte";
  import { api, type Project } from "../../lib/api.svelte";
  import { LANES, type Lane, type Plan } from "../../lib/design/plan";
  import { app } from "../../lib/state.svelte";

  let { plan, project, busy, change, settings = false, onclose, onagain }: {
    plan: Plan; project: Project; busy: boolean; change: (what: () => Promise<Plan>) => Promise<boolean>;
    settings?: boolean; onclose?: () => void; onagain?: () => void;
  } = $props();
  let auto = $state(untrack(() => plan.auto)), lanes = $state<Record<Lane, string | null>>(untrack(() => ({ ...plan.lanes })));
  async function save() { if (await change(() => api.designPlanSet(project.id, auto, { ...lanes }))) onclose?.(); }
</script>

{#if !settings}
  <section class="setup">
    <h2>{plan.board ? "GitHub needs a look" : "Connect the project's GitHub board"}</h2>
    <p>{plan.problem ?? "The plan shows the cards of a GitHub project board. Choose the board in the project's settings, and this page fills itself."}</p>
    <div class="row"><button class="primary" onclick={() => (app.view = { kind: "project", id: project.id, section: "settings" })}>Project settings</button><button onclick={onagain}>Check again</button></div>
  </section>
{:else}
  <section class="setup">
    <label class="switch"><input type="checkbox" bind:checked={auto} /><span><strong>Council keeps this board up to date</strong>
      <small>Council makes a GitHub issue in {plan.board?.repo} for each thing you ask for, and for each worker that starts without one. It labels the issue, puts it on the board and moves it when a worker starts, its work goes to review or its pull request is merged. It doesn't ask before each of these. If the repository is public, everyone can read those issues. Merging and releasing stay as they are.</small></span></label>
    <h3>Columns on GitHub</h3>
    <div class="columns">
      {#each LANES as l}
        <label>{l.name}<select bind:value={lanes[l.id]}><option value={null}>No column</option>{#each plan.columns as c}<option>{c}</option>{/each}</select></label>
      {/each}
    </div>
    {#if !lanes.testing}<p class="muted">The board on GitHub has no column for Testing. Council still shows it here, and on GitHub those cards stay in the column for In progress. Add a “Testing” option to the board's Status field on GitHub to see it there too.</p>{/if}
    <div class="row"><button class="primary" disabled={busy || !lanes.planned || !lanes.progress || !lanes.done} onclick={save}>{busy ? "Saving…" : "Save"}</button><button onclick={onclose}>Cancel</button></div>
  </section>
{/if}

<style>
  .setup { margin: 0 0 20px; padding: 20px 24px; border: 1px solid var(--border); border-radius: 16px; background: var(--surface); }
  h2 { font-size: 20px; margin: 0 0 6px; }
  h3 { font-size: 15px; margin: 18px 0 8px; }
  p { max-width: 72ch; margin: 0 0 14px; }
  .switch { display: flex; gap: 12px; align-items: flex-start; }
  .switch input { width: 20px; height: 20px; flex: none; margin-top: 1px; }
  .switch small { display: block; max-width: 78ch; color: var(--muted); font-size: 14px; }
  .columns { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 12px; margin-bottom: 14px; }
  .columns label { display: grid; gap: 4px; font-size: 14px; }
  .row { display: flex; gap: 8px; }
  button, select { min-height: 38px; border-radius: 10px; }
</style>
