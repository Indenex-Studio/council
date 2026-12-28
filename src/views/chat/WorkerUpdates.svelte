<script lang="ts">
  import { tick } from "svelte";
  import { replyTime } from "../../lib/replyTime";
  import ThreadText from "../../lib/ThreadText.svelte";
  import type { WorkerUpdate } from "../../lib/workerUpdates";
  import ChatIcon from "./ChatIcon.svelte";

  let { updates, projectId, today, open = $bindable() }: {
    updates: WorkerUpdate[]; projectId: string; today: string; open?: boolean;
  } = $props();
  let list = $state<HTMLOListElement>();

  // Handle Escape before the shell's window shortcut to leave Focus.
  function closeOnEscape(e: KeyboardEvent) {
    if (e.key !== "Escape" || !open || e.defaultPrevented || e.isComposing) return;
    e.preventDefault();
    open = false;
    (e.currentTarget as HTMLDetailsElement).querySelector("summary")?.focus();
  }

  // Chat follow can move the summary as this list opens. Reflow can also
  // move a focused link out of the list when the shell changes width.
  function keepFocusVisible(node: HTMLOListElement) {
    const details = node.closest("details")!;
    let frame = 0;
    const resize = new ResizeObserver(() => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        const focus = document.activeElement;
        if (focus && details.contains(focus)) focus.scrollIntoView({ block: "nearest", inline: "nearest" });
      });
    });
    resize.observe(node);
    return { destroy() { resize.disconnect(); cancelAnimationFrame(frame); } };
  }

  // Keep the first visible notice in place when paging extends an open group.
  $effect.pre(() => {
    const firstId = updates[0].item.id;
    const node = list;
    if (!node || node.firstElementChild?.getAttribute("data-item") === firstId) return;
    const top = node.getBoundingClientRect().top;
    const row = Array.from(node.children).find(el => el.getBoundingClientRect().bottom > top);
    if (!row) return;
    const offset = row.getBoundingClientRect().top - top;
    void tick().then(() => {
      if (row.isConnected) node.scrollTop += row.getBoundingClientRect().top - node.getBoundingClientRect().top - offset;
    });
  });
</script>

<details class="worker-updates" data-item={"updates:" + updates[0].item.id} bind:open onkeydowncapture={closeOnEscape}>
  <summary><ChatIcon name="down" size={16} /><span>Worker updates ({updates.length})</span></summary>
  {#if open}
    <!-- Make the scrollable history reachable even when no thread link resolves. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <ol aria-label="Worker updates in chronological order" bind:this={list} use:keepFocusVisible tabindex="0">
      {#each updates as update (update.item.id)}
        {@const at = replyTime(update.item.created_at, today)}
        <li data-item={update.item.id}>
          {#if at}<time datetime={at.iso} title={at.full}>{at.short}</time>{/if}
          <div><ThreadText text={update.prefix} {projectId} /><span class="mono branch">{update.branch}</span> at <span class="mono">{update.revision}</span><span class="muted">{update.detail}</span></div>
        </li>
      {/each}
    </ol>
  {/if}
</details>

<style>
  details { margin: -12px 0 -4px; font-weight: 500; }
  summary {
    list-style: none;
    cursor: pointer;
    display: inline-flex;
    min-height: 40px;
    min-width: min(13em, 100%);
    align-items: center;
    gap: 7px;
    padding: 0 9px 0 4px;
    margin-left: -4px;
    border-radius: 8px;
    color: var(--accent);
    font-weight: 600;
    line-height: 1.4;
    font-variant-numeric: tabular-nums;
  }
  summary:hover { background: var(--hover); }
  summary::-webkit-details-marker { display: none; }
  summary :global(svg) { flex: none; }
  details:not([open]) summary :global(svg) { transform: rotate(-90deg); }
  ol {
    margin: 2px 0 4px 7px;
    padding: 0 9px 0 17px;
    border-left: 2px solid var(--border);
    list-style: none;
    max-height: min(12.25em, 36cqh);
    overflow: auto;
    scrollbar-width: thin;
    scrollbar-color: color-mix(in srgb, var(--muted) 66%, var(--border)) transparent;
    scroll-padding-block: 4px;
  }
  li {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: 15px;
    align-items: baseline;
    padding: 11px 0;
    line-height: 1.64;
  }
  li:first-child { padding-top: 0; }
  li + li { border-top: 1px solid var(--border); }
  time { font-size: .9em; font-variant-numeric: tabular-nums; color: var(--muted); }
  li :global(a) { text-decoration: underline; text-underline-offset: 3px; font-weight: 600; }
  .mono { font-size: .93em; overflow-wrap: anywhere; }
  @container project-chat (max-width: 640px) {
    details { margin-top: -7px; }
    summary { min-height: 44px; }
    ol { padding-left: 12px; margin-left: 6px; max-height: min(13.3em, 36cqh); }
    li { display: block; line-height: 1.55; }
    time { display: block; margin-bottom: 2px; }
    .mono { font-size: .91em; }
    .branch { display: inline-block; max-width: 100%; }
  }
</style>
