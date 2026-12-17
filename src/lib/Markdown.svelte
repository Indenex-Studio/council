<script lang="ts">
  import { renderMarkdown } from "./markdown";
  let { text }: { text: string } = $props();
  const html = $derived(renderMarkdown(text));

  // Links must never navigate the app window. Copy the address instead.
  function onClick(e: MouseEvent) {
    const a = (e.target as HTMLElement).closest("a");
    if (!a) return;
    e.preventDefault();
    const href = a.getAttribute("href");
    if (href && !href.startsWith("#")) {
      void navigator.clipboard?.writeText(href);
      a.title = "Link copied";
    }
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="md" onclick={onClick}>{@html html}</div>

<style>
  .md { overflow-wrap: anywhere; }
  .md :global(p) { margin: 0 0 0.7em; }
  .md :global(p:last-child) { margin-bottom: 0; }
  .md :global(pre) { background: var(--code-bg); border-radius: 6px; padding: 10px 12px; overflow: auto; font-size: 12.5px; }
  .md :global(pre code) { background: none; padding: 0; }
  .md :global(ul), .md :global(ol) { padding-left: 1.4em; margin: 0 0 0.7em; }
  .md :global(blockquote) { border-left: 3px solid var(--border); margin: 0 0 0.7em; padding-left: 10px; color: var(--muted); }
  .md :global(table) { border-collapse: collapse; margin: 0 0 0.7em; }
  .md :global(th), .md :global(td) { border: 1px solid var(--border); padding: 3px 8px; }
  .md :global(h1), .md :global(h2), .md :global(h3) { font-size: 1.05em; margin: 0.8em 0 0.4em; }
  .md :global(a) { color: var(--accent); cursor: copy; }
</style>
