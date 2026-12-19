<script lang="ts">
  import { jumpToQuote, type Quote } from "./inlineReply";
  let { quote, scroller, cancel }: { quote?: Quote | null; scroller?: HTMLElement; cancel?: () => void } = $props();
  let missing = $state("");
  async function jump() {
    if (!scroller || !quote) return;
    const id = quote.id;
    try {
      missing = await jumpToQuote(scroller, id) ? "" : id;
    } catch {
      missing = id;
    }
  }
</script>

{#if quote}
  <div class="quote row">
    <button class="ghost small grow" onclick={jump} title="Jump to original message">
      <strong>↩ {cancel ? "Replying to " : ""}{quote.label || "Message"}</strong>
      <span>{quote.excerpt}</span>
      {#if missing === quote.id}<span role="status">Original message unavailable</span>{/if}
    </button>
    {#if cancel}<button class="ghost" aria-label="Cancel reply" onclick={cancel}>×</button>{/if}
  </div>
{/if}

<style>
  .quote { min-width: 0; border-left: 3px solid var(--accent); background: var(--hover); border-radius: 4px; margin: 3px 0; }
  .grow { display: block; min-width: 0; text-align: left; white-space: normal; overflow-wrap: anywhere; }
  strong { color: var(--accent); }
  span { display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
</style>
