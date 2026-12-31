<script lang="ts">
  import { api, type Decision } from "./api.svelte";
  import { projects } from "./projects.svelte";
  import ThreadText from "./ThreadText.svelte";
  import SharedMedia from "./SharedMedia.svelte";

  let { d, canAnswer = () => true }: { d: Decision; canAnswer?: () => boolean } = $props();
  let other = $state("");
  let busy = $state(false);
  // After a lost connection it may be answered or withdrawn already.
  const held = $derived(projects.decisionsStale);

  async function answer(a: string) {
    if (held || !canAnswer() || !a.trim()) return;
    busy = true;
    await projects.run(() => api.decisionAnswer(d.id, a));
    busy = false;
  }
</script>

<div class="card decision" class:open={!d.answer}>
  <div class="small muted">{d.asked_by} asks</div>
  <div class="q"><ThreadText text={d.question} projectId={d.project_id} /></div>
  {#if d.concept_only}
    <div class="small">Concept approval only. Publication requires separate approval of the final visuals.</div>
  {:else if d.signoff_sha}
    <div class="small muted">Commit <code style="overflow-wrap:anywhere">{d.signoff_sha}</code></div>
  {/if}
  {#if d.images?.length}
    <div class="imgs" data-pictures>{#each d.images as v (v)}<SharedMedia id={v} size={d.images.length > 2 ? 140 : 220} />{/each}</div>
  {/if}
  {#if d.answer}
    <div class="small">You answered: <b>{d.answer}</b></div>
  {:else}
    {#if held}<div class="small muted" role="status">Waiting to confirm that this is still open.</div>{/if}
    {#if d.signoff_for}
      <div class="opts">
        <button class="primary" disabled={busy || held || (!d.signoff_sha && !d.concept_only)} onclick={() => answer("Approve")}>{d.concept_only ? "Approve concept" : "Approve"}</button>
      </div>
      <div class="row">
        <input type="text" class="grow" placeholder="What should change?" bind:value={other} onkeydown={(e) => e.key === "Enter" && answer(other.trim() || "Request changes")} aria-label="Changes" />
        <button disabled={busy || held} onclick={() => answer(other.trim() || "Request changes")}>Request changes</button>
      </div>
    {:else if d.options.length}
      <div class="opts">
        {#each d.options as o, i (i)}
          <button class:primary={d.recommended === i} disabled={busy || held} onclick={() => answer(o)}>
            {o}{#if d.recommended === i}<span class="rec"> · recommended</span>{/if}
          </button>
        {/each}
      </div>
    {/if}
    {#if !d.signoff_for}<div class="row">
      <input type="text" class="grow" placeholder={d.options.length ? "Or answer in your own words…" : "Your answer…"} bind:value={other} onkeydown={(e) => e.key === "Enter" && answer(other)} aria-label="Answer" />
      <button disabled={busy || held || !other.trim()} onclick={() => answer(other)}>Answer</button>
    </div>{/if}
  {/if}
</div>

<style>
  .decision { display: flex; flex-direction: column; gap: 8px; padding: 10px 12px; }
  .decision.open { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .q { font-weight: 600; }
  .opts { display: flex; flex-wrap: wrap; gap: 6px; }
  .rec { font-size: 11px; opacity: 0.85; }
  .imgs { display: flex; flex-wrap: wrap; gap: 6px; }
</style>
