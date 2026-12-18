<script lang="ts">
  // While dictating: the words heard so far, live, at the bottom of the window.
  import { dictation } from "./voice.svelte";
  const mmss = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
</script>

{#if dictation.state !== "idle"}
  <div class="cap" role="status" aria-live="polite">
    <span class="dot" class:rec={dictation.state === "recording"} style="--lvl: {dictation.level}"></span>
    <span class="t small">{dictation.state === "recording" ? mmss(dictation.seconds) : "…"}</span>
    <span class="words">{dictation.live || (dictation.state === "recording" ? "Listening…" : "Finishing…")}</span>
    {#if dictation.state === "recording"}
      <button class="ghost small" onclick={() => dictation.stop()}>Done</button>
      <button class="ghost small" onclick={() => dictation.cancel()} aria-label="Cancel dictation">×</button>
    {/if}
  </div>
{/if}

<style>
  .cap { position: fixed; left: 50%; bottom: 18px; transform: translateX(-50%); z-index: 40; width: min(760px, calc(100vw - 32px)); display: flex; align-items: center; gap: 10px; padding: 10px 14px; background: var(--surface); border: 1px solid var(--border); border-radius: 14px; box-shadow: 0 6px 24px rgb(0 0 0 / 0.22); }
  .dot { width: 12px; height: 12px; border-radius: 50%; background: var(--muted); flex: none; }
  .dot.rec { background: var(--bad); box-shadow: 0 0 0 calc(2px + var(--lvl) * 7px) color-mix(in srgb, var(--bad) 30%, transparent); transition: box-shadow 0.08s; }
  .t { font-variant-numeric: tabular-nums; color: var(--muted); flex: none; }
  .words { flex: 1; min-width: 0; font-size: var(--text-size, 15px); line-height: 1.45; max-height: 4.4em; overflow: hidden; display: flex; flex-direction: column-reverse; }
</style>
