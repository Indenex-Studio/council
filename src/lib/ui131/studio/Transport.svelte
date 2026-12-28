<script lang="ts">
  import type { Snippet } from "svelte";
  import { canSeek } from "./media";
  import { formatTime } from "./time";

  let { time, duration, playing, muted, notes, selected, disabled, onplay, onmute, onseek, onselect, actions, poster }: {
    time: number;
    duration: number;
    playing: boolean;
    muted: boolean;
    notes: readonly { id: string; time: number | null }[];
    selected: string | null;
    disabled: boolean;
    onplay: () => void;
    onmute: () => void;
    onseek: (seconds: number) => void;
    onselect: (id: string) => void;
    actions: Snippet;
    /** Optional image of the current frame, never a placeholder for other times. */
    poster?: string;
  } = $props();

  const length = $derived(Number.isFinite(duration) && duration > 0 ? duration : 0);
  const current = $derived(Number.isFinite(time) ? Math.min(length, Math.max(0, time)) : 0);
  const locked = $derived(disabled || !length);
  const markers = $derived(notes.flatMap(({ id, time }, index) =>
    time !== null && canSeek(time, length)
      ? [{ id, time, number: index + 1 }] : []
  ).sort((a, b) => a.time - b.time));

  function seek(value: number) {
    if (!locked && Number.isFinite(value)) onseek(Math.max(0, Math.min(length, value)));
  }

  function onKey(event: KeyboardEvent) {
    if (locked || event.ctrlKey || event.altKey || event.metaKey) return;
    const step = event.shiftKey ? 1 : 0.1;
    switch (event.key) {
      case "ArrowLeft": case "ArrowDown": seek(current - step); break;
      case "ArrowRight": case "ArrowUp": seek(current + step); break;
      case "Home": seek(0); break;
      case "End": seek(length); break;
      default: return;
    }
    event.preventDefault();
  }
</script>

<div class="transport">
  <div class="bar">
    <div class="control">
      <button class="ghost step" disabled={locked || current === 0} aria-label="Back one second" title="Back one second" onclick={() => seek(current - 1)}>
        <svg aria-hidden="true" viewBox="0 0 24 24"><path d="M5 5v14M19 5 9 12l10 7Z"/></svg>
      </button>
      <button class="primary play" {disabled} aria-label={playing ? "Pause" : "Play"} title={playing ? "Pause" : "Play"} onclick={onplay}>
        <svg aria-hidden="true" viewBox="0 0 24 24">
          {#if playing}<path d="M8 5v14m8-14v14" stroke-width="4"/>
          {:else}<path d="M7 4 20 12 7 20Z" fill="currentColor"/>{/if}
        </svg>
      </button>
      <button class="ghost step" disabled={locked || current === length} aria-label="Forward one second" title="Forward one second" onclick={() => seek(current + 1)}>
        <svg aria-hidden="true" viewBox="0 0 24 24"><path d="M19 5v14M5 5l10 7-10 7Z"/></svg>
      </button>
    </div>
    <div class="clock">{formatTime(time)}<span>&nbsp;/ {formatTime(duration)}</span></div>
    <button class="ghost volume" {disabled} aria-label={muted ? "Unmute" : "Mute"} title={muted ? "Unmute" : "Mute"} onclick={onmute}>
      <svg aria-hidden="true" viewBox="0 0 24 24">
        <path d="M2 9v6h4l6 5V4L6 9Z"/>
        {#if muted}<path d="m16 9 5 6m0-6-5 6"/>
        {:else}<path d="M16 8q4 4 0 8m3-11q7 7 0 14"/>{/if}
      </svg>
    </button>
    {@render actions()}
  </div>

  {#if length}
    <div class="ruler" aria-hidden="true">
      {#each [0, 1, 2, 3, 4, 5, 6] as tick}
        <span>{formatTime(length * tick / 6, length < 6)}</span>
      {/each}
    </div>
    <div class="track" style:--at={(current / length) * 100 + "%"}>
      <div class="strip" aria-hidden="true">
        <div class="progress"></div>
        {#if poster && !playing}
          <img alt="" src={poster} />
        {/if}
      </div>
      <input type="range" min="0" max={length} step="any" value={current} {disabled}
        aria-label="Video position" aria-valuetext={formatTime(current) + " of " + formatTime(length)}
        title="Seek with arrow keys, or Shift and an arrow for one second"
        onkeydown={onKey} oninput={event => seek(event.currentTarget.valueAsNumber)} />
      {#each markers as m (m.id)}
        {@const label = "Note " + m.number + " at " + formatTime(m.time)}
        <button class="marker" aria-current={selected === m.id ? "true" : undefined}
          aria-label={label} title={label} {disabled} onclick={() => onselect(m.id)}
          style:left={"clamp(13px, " + 100 * m.time / length + "%, 100% - 13px)"}>
          {m.number}
        </button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .transport { container: transport / inline-size; }
  .bar, .control { display: flex; gap: 12px; align-items: center; }
  .bar { flex-wrap: wrap; padding: 16px 0 18px; }
  .control { gap: 5px; }
  .bar button { display: grid; place-items: center; width: 36px; height: 36px; padding: 0; }
  .bar .play { border-radius: 50%; width: 38px; height: 38px; }
  svg { width: 20px; height: 20px; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linejoin: round; stroke-linecap: round; }
  .clock, .ruler { font: 550 14px/1.4 var(--mono); letter-spacing: 0; word-spacing: 0; }
  .clock { margin-right: auto; white-space: nowrap; }
  .clock span, .ruler { color: var(--muted); }
  .ruler { display: flex; justify-content: space-between; font-size: 12px; }
  .track { position: relative; margin-top: 27px; height: 42px; }
  .strip, input { position: absolute; inset: 0; width: 100%; height: 100%; border-radius: 7px; }
  .strip { overflow: hidden; background: var(--sidebar); border: 1px solid var(--border); }
  .strip::after, .track::before {
    content: ""; position: absolute; inset: 0;
    background: repeating-linear-gradient(to right, var(--muted) 0 1px, transparent 1px calc(100% / 60));
    opacity: 0.25;
  }
  .track::before { top: -14px; height: 6px; opacity: 0.6; }
  .progress { height: 100%; width: var(--at); background: color-mix(in srgb, var(--accent) 28%, transparent); }
  img { position: absolute; top: 0; left: clamp(0px, var(--at) - 36px, 100% - 72px); width: 72px; height: 100%; object-fit: contain; }
  input { appearance: none; margin: 0; padding: 0; background: transparent; cursor: pointer; }
  input:disabled { cursor: default; }
  input::-webkit-slider-thumb { appearance: none; height: 50px; width: 4px; border-radius: 3px; background: var(--accent); box-shadow: 0 0 0 2px var(--bg); }
  input::-moz-range-thumb { height: 50px; width: 4px; border-radius: 3px; background: var(--accent); box-shadow: 0 0 0 2px var(--bg); border: 0; }
  .marker {
    position: absolute; top: -24px; transform: translateX(-50%); min-width: 26px; height: 26px;
    padding: 0 3px; color: var(--accent); border-color: var(--accent); box-shadow: 0 0 0 2px var(--bg);
    font-size: 12px; font-weight: 650;
  }
  .marker[aria-current], .marker:hover:not(:disabled) { background: var(--accent); color: var(--accent-text); z-index: 1; }
  .marker:focus-visible { z-index: 2; }
  @container transport (max-width: 620px) {
    .bar { gap: 7px; padding: 13px 0; }
    .clock { font-size: 12px; }
    .clock span, .ruler span:nth-child(even) { display: none; }
    .control { gap: 0; }
    .bar button { width: 31px; height: 34px; }
    .bar .play { width: 34px; height: 34px; }
    .track { height: 36px; }
    .ruler { font-size: 11px; }
  }
  @container transport (max-width: 360px) {
    .bar .step { display: none; }
  }
</style>
