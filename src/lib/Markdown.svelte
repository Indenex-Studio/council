<script lang="ts">
  import { api } from "./api.svelte";
  import { renderMarkdown } from "./markdown";
  import { app } from "./state.svelte";
  import { linkThreads, openWorker, threadsNamed } from "./threadLinks";
  // With a project, the worker threads the text names link to them.
  // A link that couldn't be opened is reported in the window's error banner, or to onLinkError.
  let { text, streaming = false, projectId = null, onLinkError }: { text: string; streaming?: boolean; projectId?: string | null; onLinkError?: (message: string) => void } = $props();
  const named = $derived(threadsNamed(text, projectId));
  const html = $derived(linkThreads(renderMarkdown(text, !streaming), named));
  let root: HTMLDivElement | undefined = $state();

  // A Copy button on each code block (added after each render).
  $effect(() => {
    void html;
    if (!root) return;
    for (const pre of root.querySelectorAll("pre")) {
      if (pre.parentElement?.classList.contains("codewrap")) continue;
      const wrap = document.createElement("div");
      wrap.className = "codewrap";
      pre.replaceWith(wrap);
      wrap.appendChild(pre);
      const b = document.createElement("button");
      b.type = "button";
      b.className = "ghost tiny codecopy";
      b.textContent = "Copy";
      b.title = "Copy this block";
      wrap.appendChild(b);
    }
  });

  async function copyText(t: string) {
    try {
      await navigator.clipboard.writeText(t);
    } catch {
      const ta = document.createElement("textarea");
      ta.value = t;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      ta.remove();
    }
  }

  async function openLink(href: string) {
    try {
      await api.openWebLink(href);
    } catch (e) {
      if (onLinkError) onLinkError(String(e));
      else app.error = String(e);
    }
  }

  // Links must never navigate the app window. Web links open in the browser, once per double click.
  function onClick(e: MouseEvent) {
    const btn = (e.target as HTMLElement).closest("button.codecopy");
    if (btn) {
      const code = btn.parentElement?.querySelector("pre")?.textContent ?? "";
      void copyText(code.replace(/\n$/, ""));
      btn.textContent = "Copied";
      setTimeout(() => (btn.textContent = "Copy"), 1200);
      return;
    }
    const a = (e.target as HTMLElement).closest("a");
    if (!a) return;
    e.preventDefault();
    if (a.dataset.thread && projectId) return openWorker(a.dataset.thread, projectId);
    const href = a.getAttribute("href");
    if (href && !href.startsWith("#") && e.detail < 2) void openLink(href);
  }
  // The middle button. (WebKit before 2.46 sends it as an ordinary click instead.)
  function onAuxClick(e: MouseEvent) {
    const href = (e.target as HTMLElement).closest("a")?.getAttribute("href");
    if (e.button !== 1 || !href || href.startsWith("#")) return;
    e.preventDefault();
    if (e.detail < 2) void openLink(href);
  }
  // A held Enter key clicks a link again and again.
  function onKeyDown(e: KeyboardEvent) {
    if (e.key === "Enter" && e.repeat && (e.target as HTMLElement).closest("a")) e.preventDefault();
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="md" bind:this={root} onclick={onClick} onauxclick={onAuxClick} onkeydown={onKeyDown}>{@html html}</div>

<style>
  /* Messages: the user's text size, roomy lines, and structure that stands out so long answers read
     in chunks: headings with space above, list items spaced apart, bold in the text colour. */
  .md { overflow-wrap: anywhere; font-size: var(--text-size, 15px); line-height: 1.62; max-width: 78ch; }
  .md :global(p) { margin: 0 0 0.85em; }
  .md :global(p:last-child), .md :global(ul:last-child), .md :global(ol:last-child) { margin-bottom: 0; }
  .md :global(strong) { font-weight: 650; color: var(--text); }
  .md :global(pre) { background: var(--code-bg); border-radius: 8px; padding: 10px 12px; overflow: auto; font-size: 0.85em; line-height: 1.5; margin: 0 0 0.85em; }
  .md :global(code) { font-size: 0.88em; }
  .md :global(.codewrap) { position: relative; }
  .md :global(.codecopy) { position: absolute; top: 6px; right: 6px; font-size: 11.5px; padding: 1px 8px; background: var(--surface); border: 1px solid var(--border); border-radius: 6px; opacity: 0.85; }
  .md :global(.codewrap:hover .codecopy) { opacity: 1; }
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
  .md :global(a.thread-link) { cursor: pointer; }
</style>
