<script lang="ts">
  import type { Decision } from "../../lib/api.svelte";
  import DecisionCard from "../../lib/DecisionCard.svelte";
  import ChatIcon from "./ChatIcon.svelte";

  let { decisions, canAnswer }: { decisions: Decision[]; canAnswer: () => boolean } = $props();
  // Keep the cards mounted when folded, including any unsent corrections.
  let folded = $state(window.innerHeight < 620);
</script>

<section aria-label="Pending decisions" class:looks={decisions.some(d => d.looks?.length)}>
  <button class="ghost toggle" aria-expanded={!folded} onclick={() => folded = !folded}>
    {decisions.length} pending {decisions.length === 1 ? "decision" : "decisions"}
    <span>{folded ? "Review" : "Collapse"}</span>
    <ChatIcon name={folded ? "down" : "up"} size={16} />
  </button>
  <div class="cards" hidden={folded}>
    {#each decisions as d (d.id)}
      <div class:visual={d.signoff_for && d.images?.length === 1}>
        <DecisionCard {d} {canAnswer} />
      </div>
    {/each}
  </div>
</section>

<style>
  section {
    width: var(--measure);
    display: flex;
    flex-direction: column;
    max-height: 38%;
    min-height: 34px;
    flex: 0 1 auto;
  }
  /* Pictures to choose from need more room than a question. */
  section.looks { max-height: 70%; }
  section:has(.cards:not([hidden])) { min-height: min(94px, 25cqh); }
  .toggle {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: 34px;
    padding: 4px;
    font-size: 0.92em;
    color: var(--accent);
    font-weight: 600;
  }
  .toggle span { margin-left: auto; }
  .cards { overflow: auto; overscroll-behavior: contain; padding: 3px; }
  .cards > div + div { margin-top: 10px; }
  .cards :global(.decision.open) {
    border: 1px solid color-mix(in srgb, var(--accent) 48%, var(--border));
    box-shadow: none;
    border-radius: 14px;
    padding: clamp(10px, 2cqw, 18px);
    gap: 10px;
  }
  .cards :global(.decision > :first-child) { color: var(--accent); font-size: 1em; font-weight: 620; }
  .cards :global(.q) { font-size: var(--text-size, 16px); }
  .cards :global(.decision > .row) { flex-wrap: wrap; }
  .cards :global(input) { min-width: min(12em, 100%); min-height: 38px; }
  .cards :global(button:not(.thumb)) { max-width: 100%; min-height: 38px; border-radius: 9px; }
  .cards :global(.thumb) { max-width: 100%; }
  .cards :global(.decision button:not(.primary, .thumb)) { color: var(--accent); }
  /* A single proof can sit beside its question. Keep the complete revision and
     publication warning in the normal flow, even when there is no preview. */
  @container project-chat (min-width: 640px) {
    .visual :global(.decision.open) {
      display: grid;
      grid-template-columns: auto 1fr min(31%, 230px);
      align-items: center;
    }
    .visual :global(.decision > :is(.small, .q)) { grid-column: 1 / 3; }
    .visual :global(.decision > .imgs) { grid-column: 3; grid-row: 1 / 4; }
    .visual :global(.decision > .row) { grid-column: 2 / -1; }
  }
  @container project-chat (max-width: 639px) {
    .cards :global(button:not(.thumb)), .cards :global(input) { min-height: 44px; }
    .cards :global(input) { font-size: 16px; }
    .cards :global(.decision > .row button) { flex: 1 0 auto; }
    .cards :global(.opts button) { flex: 1 1 auto; }
    .visual :global(.decision.open) {
      display: grid;
      grid-template-columns: minmax(0, 1fr) minmax(0, 1.15fr);
      gap: 7px;
      align-items: center;
    }
    .visual :global(.decision > .imgs) { grid-column: 2; grid-row: 1 / 3; }
    .visual :global(.thumb) { height: auto; aspect-ratio: 5/3; }
    .visual :global(.decision > .small:not(:first-child)) { grid-column: 1 / -1; }
    .visual :global(.decision > .row) { display: contents; }
    .visual :global(.decision > .row input) { grid-column: 1 / -1; grid-row: 4; }
    .visual :global(.decision > .opts), .visual :global(.decision > .row button) { grid-row: 5; }
    .visual :global(.decision button:not(.thumb)) { padding-inline: 6px; font-size: .94em; }
    .visual :global(.decision > .q) { font-size: 1em; }
  }
</style>
