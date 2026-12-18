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
  /* Messages: the user's text size, roomy lines, and structure that stands out so long answers read
     in chunks: headings with space above, list items spaced apart, bold in the text colour. */
  .md { overflow-wrap: anywhere; font-size: var(--text-size, 15px); line-height: 1.62; max-width: 78ch; }
  .md :global(p) { margin: 0 0 0.85em; }
  .md :global(p:last-child), .md :global(ul:last-child), .md :global(ol:last-child) { margin-bottom: 0; }
  .md :global(strong) { font-weight: 650; color: var(--text); }
  .md :global(pre) { background: var(--code-bg); border-radius: 8px; padding: 10px 12px; overflow: auto; font-size: 0.85em; line-height: 1.5; margin: 0 0 0.85em; }
  .md :global(code) { font-size: 0.88em; }
  .md :global(pre code) { background: none; padding: 0; font-size: 1em; }
  .md :global(ul), .md :global(ol) { padding-left: 1.35em; margin: 0 0 0.85em; }
  .md :global(li) { margin: 0.3em 0; }
  .md :global(li::marker) { color: var(--accent); }
  .md :global(li > p) { margin: 0 0 0.3em; }
  .md :global(blockquote) { border-left: 3px solid var(--accent); margin: 0 0 0.85em; padding: 2px 0 2px 12px; color: var(--muted); }
  .md :global(table) { border-collapse: collapse; margin: 0 0 0.85em; font-size: 0.92em; }
  .md :global(th), .md :global(td) { border: 1px solid var(--border); padding: 4px 9px; }
  .md :global(th) { background: var(--hover); }
  .md :global(h1), .md :global(h2), .md :global(h3), .md :global(h4) { font-size: 1.08em; font-weight: 650; margin: 1.1em 0 0.45em; line-height: 1.35; }
  .md :global(h1:first-child), .md :global(h2:first-child), .md :global(h3:first-child), .md :global(h4:first-child) { margin-top: 0; }
  .md :global(h1), .md :global(h2) { font-size: 1.15em; padding-bottom: 0.2em; border-bottom: 1px solid var(--border); }
  .md :global(hr) { border: 0; border-top: 1px solid var(--border); margin: 1em 0; }
  .md :global(a) { color: var(--accent); cursor: copy; }
</style>
