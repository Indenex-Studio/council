<script lang="ts">
  // A small coloured mark per backend (not the vendors' logos).
  import type { BackendKind } from "./api.svelte";
  let { kind, size = 16 }: { kind: BackendKind; size?: number } = $props();
</script>

<span
  class="mark {kind}"
  style="width:{size}px;height:{size}px;font-size:{Math.round(size * 0.62)}px"
  title={kind === "claude" ? "Claude" : "ChatGPT"}
  aria-label={kind === "claude" ? "Claude" : "ChatGPT"}>{kind === "claude" ? "C" : "G"}</span>

<style>
  .mark {
    display: inline-grid;
    place-items: center;
    border-radius: 5px;
    color: #fff;
    font-weight: 700;
    flex: none;
    line-height: 1;
  }
  .claude { background: var(--claude); }
  .codex { background: var(--codex); }
</style>
