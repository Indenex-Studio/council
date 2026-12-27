<script lang="ts">
  // Code with syntax highlighting and line numbers. highlight.js escapes the text; its output is
  // only spans with classes. The text shows at once; colours follow when the highlighter has loaded.
  import { onMount } from "svelte";
  import DOMPurify from "dompurify";
  import { highlighter, loadHighlighter } from "./highlight.svelte";

  let { code, lang = null }: { code: string; lang?: string | null } = $props();

  onMount(() => void loadHighlighter());

  const html = $derived.by(() => {
    const hljs = highlighter();
    if (!hljs) return null;
    let out: string;
    try {
      out = lang && hljs.getLanguage(lang) ? hljs.highlight(code, { language: lang }).value : hljs.highlightAuto(code.slice(0, 200_000)).value;
    } catch {
      out = code.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
    }
    return DOMPurify.sanitize(out, { ALLOWED_TAGS: ["span"], ALLOWED_ATTR: ["class"] });
  });
  const lines = $derived(code.split("\n").length);
</script>

<div class="code">
  <pre class="nums" aria-hidden="true">{Array.from({ length: lines }, (_, i) => i + 1).join("\n")}</pre>
  <pre class="src"><code class="hljs">{#if html === null}{code}{:else}{@html html}{/if}</code></pre>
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
