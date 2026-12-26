<script lang="ts">
  // Plain text (Council's notes, question cards) with links to the worker threads it names.
  import { openWorker, targets, threadParts, threadsNamed } from "./threadLinks";
  let { text, projectId }: { text: string; projectId: string } = $props();
  const named = $derived(threadsNamed(text, projectId));
  const known = $derived(targets(named));
  const parts = $derived(named ? threadParts(text) : [{ text }]);
  function open(e: MouseEvent, id: string) {
    e.preventDefault();
    openWorker(id, projectId);
  }
</script>

{#each parts as p, i (i)}{@const to = p.number === undefined ? undefined : known.get(p.number)}{#if to}<a href="#thread" class="thread-link" title="Open worker thread: {to.title}" onclick={(e) => open(e, to.id)}>{p.text}</a>{:else}{p.text}{/if}{/each}

<style>
  a { color: var(--accent); cursor: pointer; }
</style>
