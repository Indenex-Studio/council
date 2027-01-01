<script lang="ts">
  import { onMount } from "svelte";
  import { assistant } from "../lib/assistant.svelte";
  import { pageNow } from "../lib/assistantPage";
  import ProjectTimeline from "./ProjectTimeline.svelte";

  // Beside another page it knows which one that is.
  const page = $derived(pageNow());

  onMount(() => void assistant.load());
</script>

{#if assistant.project}
  {#key assistant.project.coordinator_account_id}
    <div class="all">
      {#if page}<p class="on small muted" title="The assistant is told that this page is open">You're on <b>{page.label}</b></p>{/if}
      <ProjectTimeline project={assistant.project} assistant page={page?.text} />
    </div>
  {/key}
{:else if assistant.error}
  <div class="failed">
    <div class="error-box" role="alert">{assistant.error}</div>
    <button onclick={() => assistant.load()}>Retry</button>
  </div>
{:else}<div class="failed muted">Loading…</div>{/if}

<style>
  .all { height: 100%; min-height: 0; display: flex; flex-direction: column; }
  .all > :global(.chat) { flex: 1; min-height: 0; height: auto; }
  .on { margin: 0; padding: 8px 14px; border-bottom: 1px solid var(--border); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .failed { padding: 24px 28px; display: grid; gap: 12px; justify-items: start; }
</style>
