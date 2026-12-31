<script lang="ts">
  import { MarkdownBlocks, renderMarkdown } from "./markdown";
  import { addThreadLinks, linkThreads, openWorker, targets, threadsNamed, type ThreadTarget } from "./threadLinks";
  // With a project, the worker threads the text names link to them.
  let { text, streaming = false, projectId = null }: { text: string; streaming?: boolean; projectId?: string | null } = $props();
  const named = $derived(threadsNamed(text, projectId));
  // Read once for the whole message: a long one can name hundreds of workers in as many blocks.
  const known = $derived(targets(named));
  // A message that was seen being written keeps being drawn block by block if this component is still there when
  // it is finished, so that a selection, the focused Copy button and a code block's sideways scroll stay.
  let streamed = false;
  const byBlock = $derived((streamed ||= streaming));
  const html = $derived(byBlock ? "" : linkThreads(renderMarkdown(text), known));
  let root: HTMLDivElement | undefined = $state();

  // A Copy button on each code block (added after each render).
  $effect(() => {
    void html;
    if (!root) return;
    if (byBlock) drawBlocks(root);
    else addCopyButtons(root);
  });

  // While a reply is being written, replace only the blocks that changed. Redrawing all of it for every
  // few words costs more the longer the reply gets, and drops a selection in the finished part.
  function drawBlocks(el: HTMLElement) {
    const blocks = new MarkdownBlocks();
    type Known = ReadonlyMap<number, ThreadTarget>;
    // `numbers` are the threads the block names, once there was any worker to look for.
    const shown: { block: string; known: Known; numbers?: Set<number>; nodes: ChildNode[] }[] = [];
    const sameLinks = (numbers: Set<number>, a: Known, b: Known) =>
      [...numbers].every(n => a.get(n)?.id === b.get(n)?.id && a.get(n)?.title === b.get(n)?.title);
    $effect(() => {
      const next = blocks.render(text);
      for (const old of shown.splice(next.length)) for (const node of old.nodes) node.remove();
      next.forEach((block, i) => {
        const old = shown[i];
        const same = old?.block === block;
        if (same && (old.known === known || (old.numbers && sameLinks(old.numbers, old.known, known)))) {
          old.known = known;
          return;
        }
        const part = document.createElement("template");
        part.innerHTML = block;
        const numbers = known.size ? addThreadLinks(part.content, known) : undefined;
        if (same && numbers && sameLinks(numbers, old.known, known)) return void Object.assign(old, { known, numbers });
        addCopyButtons(part.content);
        const nodes = [...part.content.childNodes];
        el.insertBefore(part.content, old?.nodes[0] ?? null);
        for (const node of old?.nodes ?? []) node.remove();
        shown[i] = { block, known, numbers, nodes };
      });
    });
  }

  function addCopyButtons(within: ParentNode) {
    for (const pre of within.querySelectorAll("pre")) {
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
  }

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

  // Links must never navigate the app window. Copy the address instead.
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
    if (href && !href.startsWith("#")) {
      void navigator.clipboard?.writeText(href);
      a.title = "Link copied";
    }
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="md" bind:this={root} onclick={onClick}>{@html html}</div>

<style>
  /* Messages: the user's text size, roomy lines, and structure that stands out so long answers read
     in chunks: headings with space above, list items spaced apart, bold in the text colour. */
  .md { overflow-wrap: anywhere; font-size: var(--text-size, 15px); line-height: var(--text-leading, 1.62); font-weight: var(--text-weight, 400); letter-spacing: var(--letter-spacing, normal); word-spacing: var(--word-spacing, normal); max-width: 78ch; }
  .md :global(p) { margin: 0 0 0.85em; }
  .md :global(p:last-child), .md :global(ul:last-child), .md :global(ol:last-child) { margin-bottom: 0; }
  .md :global(strong) { font-weight: max(650, calc(var(--text-weight, 400) + 180)); color: var(--text); }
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
  .md :global(h1), .md :global(h2), .md :global(h3), .md :global(h4) { font-size: 1.08em; font-weight: max(650, calc(var(--text-weight, 400) + 180)); margin: 1.1em 0 0.45em; line-height: 1.35; }
  .md :global(h1:first-child), .md :global(h2:first-child), .md :global(h3:first-child), .md :global(h4:first-child) { margin-top: 0; }
  .md :global(h1), .md :global(h2) { font-size: 1.15em; padding-bottom: 0.2em; border-bottom: 1px solid var(--border); }
  .md :global(hr) { border: 0; border-top: 1px solid var(--border); margin: 1em 0; }
  .md :global(a) { color: var(--accent); cursor: copy; }
  .md :global(a.thread-link) { cursor: pointer; }
</style>
