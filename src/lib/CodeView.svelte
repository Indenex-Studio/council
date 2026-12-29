<script lang="ts">
  // Code with syntax highlighting and line numbers. highlight.js escapes the text; its output is
  // only spans with classes. The text shows at once; colours follow when the highlighter has loaded.
  import { tick } from "svelte";
  import DOMPurify from "dompurify";
  import { highlighter, loadHighlighter } from "./highlight.svelte";
  import { keepSelection } from "./keepSelection";

  let { code, lang = null }: { code: string; lang?: string | null } = $props();

  let view: HTMLElement;
  let selecting = $state(false);
  // Null while the text is plain.
  let hljs = $state.raw(highlighter());
  // Again for each new code, not only on opening: switching files or versions keeps this component, and
  // an earlier download may have failed.
  $effect(() => {
    void code;
    void lang;
    void loadHighlighter();
  });
  // Colouring replaces the text's nodes: not in the middle of a drag, and what is selected stays selected.
  $effect(() => {
    const ready = highlighter();
    if (!ready || hljs || selecting) return;
    const restore = keepSelection(view);
    hljs = ready;
    void tick().then(restore);
  });

  // HTML reads every line ending as \n and drops NUL characters. Settling both here, with the usual
  // stand-in for NUL, keeps plain and coloured text identical, so places in one are places in the other.
  const text = $derived(code.replace(/\r\n?/g, "\n").replaceAll("\0", "\uFFFD"));
  const escape = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  // Guessing the language tries each of them, so only the start is coloured. The rest follows as plain text.
  const GUESS_LIMIT = 200_000;
  const html = $derived.by(() => {
    if (!hljs) return null;
    let out: string;
    try {
      if (lang && hljs.getLanguage(lang)) out = hljs.highlight(text, { language: lang }).value;
      else {
        // Never between the two halves of a character such as an emoji.
        const cut = /[\uD800-\uDBFF]/.test(text[GUESS_LIMIT - 1] ?? "") ? GUESS_LIMIT - 1 : GUESS_LIMIT;
        out = hljs.highlightAuto(text.slice(0, cut)).value + escape(text.slice(cut));
      }
    } catch {
      out = escape(text);
    }
    // FORCE_BODY: without it, spaces, line ends and form feeds at the very start can be dropped.
    return DOMPurify.sanitize(out, { ALLOWED_TAGS: ["span"], ALLOWED_ATTR: ["class"], FORCE_BODY: true });
  });
  const lines = $derived(text.split("\n").length);
</script>

<!-- On the whole window: a drag that ends in the code can start beside it, and others may stop these events. -->
<svelte:window onpointerdowncapture={() => (selecting = true)} onpointerupcapture={() => (selecting = false)}
  onpointercancelcapture={() => (selecting = false)} onblur={() => (selecting = false)} />

<div class="code">
  <pre class="nums" aria-hidden="true">{Array.from({ length: lines }, (_, i) => i + 1).join("\n")}</pre>
  <pre class="src"><code class="hljs" bind:this={view}>{#if html === null}{text}{:else}{@html html}{/if}</code></pre>
</div>

<style>
  .code { display: flex; font-family: var(--mono); font-size: 12.5px; line-height: 1.5; background: var(--code-bg); border-radius: 6px; overflow: auto; }
  pre { margin: 0; padding: 10px 12px; }
  .nums { text-align: right; color: var(--muted); user-select: none; border-right: 1px solid var(--border); flex: none; }
  .src { flex: 1; min-width: 0; }
  .code :global(.hljs-keyword), .code :global(.hljs-selector-tag), .code :global(.hljs-built_in) { color: var(--syn-keyword); }
  .code :global(.hljs-string), .code :global(.hljs-attr) { color: var(--syn-string); }
  .code :global(.hljs-number), .code :global(.hljs-literal) { color: var(--syn-number); }
  .code :global(.hljs-comment) { color: var(--muted); font-style: italic; }
  .code :global(.hljs-title), .code :global(.hljs-function) { color: var(--syn-title); }
  .code :global(.hljs-type), .code :global(.hljs-tag), .code :global(.hljs-name) { color: var(--syn-type); }
</style>
