<script lang="ts">
  // Says how sure a statement is, in words. "source" is the normal case and stays quiet.
  import type { Basis, EvidenceState, SourceRef } from "./types";
  let { basis, state, source }: { basis?: Basis; state?: EvidenceState; source?: SourceRef } = $props();
  const WORDS = { name: "Name match, not confirmed", forecast: "Forecast", hypothesis: "Proposal" } as const;
  const STATES = { proposal: "Proposal", implemented: "In the code", playtest: "In playtest", released: "Released" } as const;
  const text = $derived(state ? STATES[state] : basis && basis !== "source" ? WORDS[basis] : "");
</script>

{#if text}<span class="basis" class:sure={state === "released" || state === "implemented"} title={source ? `From ${source.path}${source.anchor ? " · " + source.anchor : ""}, ${source.revision}` : undefined}>{text}</span>{/if}

<style>
  .basis { font-size: 12px; font-weight: 600; color: var(--warn); white-space: nowrap; }
  .sure { color: var(--ok); }
</style>
