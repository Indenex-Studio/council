<script lang="ts">
  import { api, type Decision } from "./api";
  import { projects } from "./projects.svelte";

  let { d }: { d: Decision } = $props();
  let other = $state("");
  let busy = $state(false);

  async function answer(a: string) {
    if (!a.trim()) return;
    busy = true;
    await projects.run(() => api.decisionAnswer(d.id, a));
    busy = false;
  }
</script>

<div class="card decision" class:open={!d.answer}>
  <div class="small muted">{d.asked_by} asks</div>
  <div class="q">{d.question}</div>
  {#if d.answer}
    <div class="small">You answered: <b>{d.answer}</b></div>
  {:else}
    {#if d.options.length}
      <div class="opts">
        {#each d.options as o, i (i)}
          <button class:primary={d.recommended === i} disabled={busy} onclick={() => answer(o)}>
            {o}{#if d.recommended === i}<span class="rec"> · recommended</span>{/if}
          </button>
        {/each}
      </div>
    {/if}
    <div class="row">
      <input type="text" class="grow" placeholder={d.options.length ? "Or answer in your own words…" : "Your answer…"} bind:value={other} onkeydown={(e) => e.key === "Enter" && answer(other)} aria-label="Answer" />
      <button disabled={busy || !other.trim()} onclick={() => answer(other)}>Answer</button>
    </div>
  {/if}
</div>

<style>
  .decision { display: flex; flex-direction: column; gap: 8px; padding: 10px 12px; }
  .decision.open { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .q { font-weight: 600; }
  .opts { display: flex; flex-wrap: wrap; gap: 6px; }
  .rec { font-size: 11px; opacity: 0.85; }
</style>
