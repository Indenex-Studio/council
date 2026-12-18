<script lang="ts">
  // Dictate into a text box: click to talk, click again to stop (Esc cancels). Transcribed on this
  // computer; the text lands in the box for you to edit before sending.
  import { dictation } from "./voice.svelte";

  let { onText, disabled = false }: { onText: (text: string) => void; disabled?: boolean } = $props();
  const id = Math.random().toString(36).slice(2);
  const mine = $derived(dictation.owner === id);
  const rec = $derived(mine && dictation.state === "recording");
  const working = $derived(mine && dictation.state === "working");
  let showErr = $state(false);

  async function click() {
    showErr = true;
    await dictation.toggle(id, onText);
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape" && rec) dictation.cancel();
  }
  const mmss = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
</script>

<svelte:window onkeydown={onKey} />

<span class="mic-wrap">
  <button
    type="button"
    class="ghost mic"
    class:rec
    style="--lvl: {rec ? dictation.level : 0}"
    onclick={click}
    disabled={disabled || working || (dictation.state !== "idle" && !mine)}
    title={rec ? "Stop and transcribe (Esc cancels)" : "Dictate (Ctrl+Shift+Space in any text box)"}
    aria-label={rec ? "Stop dictation" : "Dictate"}
    aria-pressed={rec}
  >
    {#if working}<span class="spin" aria-hidden="true"></span>{:else}<svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true"><path fill="currentColor" d="M12 15a3 3 0 0 0 3-3V6a3 3 0 1 0-6 0v6a3 3 0 0 0 3 3Zm5-3a5 5 0 0 1-10 0H5a7 7 0 0 0 6 6.92V22h2v-3.08A7 7 0 0 0 19 12Z" /></svg>{/if}
    {#if rec}<span class="t">{mmss(dictation.seconds)}</span>{/if}
  </button>
  {#if showErr && dictation.error && dictation.state === "idle"}<span class="small err" role="status">{dictation.error} <button class="ghost x" onclick={() => (dictation.error = null)} aria-label="Dismiss">×</button></span>{/if}
</span>

<style>
  .mic-wrap { display: inline-flex; align-items: center; position: relative; flex: none; }
  .mic { display: inline-flex; align-items: center; gap: 4px; padding: 4px 8px; border-radius: 999px; position: relative; }
  .mic.rec { color: #fff; background: var(--bad); box-shadow: 0 0 0 calc(2px + var(--lvl) * 6px) color-mix(in srgb, var(--bad) 35%, transparent); transition: box-shadow 0.08s; }
  .t { font-size: 12px; font-variant-numeric: tabular-nums; }
  .spin { width: 14px; height: 14px; border: 2px solid var(--muted); border-top-color: transparent; border-radius: 50%; animation: s 0.8s linear infinite; }
  @keyframes s { to { transform: rotate(360deg); } }
  .err { position: absolute; bottom: calc(100% + 6px); right: 0; width: max-content; max-width: 18rem; color: var(--bad); background: var(--surface); border: 1px solid var(--border); border-radius: 6px; padding: 4px 8px; z-index: 5; box-shadow: 0 2px 8px rgb(0 0 0 / 0.15); }
  .x { padding: 0 4px; }
</style>
