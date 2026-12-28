<script lang="ts">
  import { onMount, tick } from "svelte";
  import { type Parked, type ThreadEvent, type ChatEvent, onEvent } from "../lib/api.svelte";
  import { historyAround, type HistoryPage, type Source } from "../lib/parking";
  import Icon from "./ParkingIcon.svelte";

  // The board keys this component by project, card, source, item and association.
  let { card, source, projectName, compact, close, jump }: {
    card: Parked; source: Source; projectName: string; compact: boolean;
    close: () => void; jump: () => void;
  } = $props();
  const action = $derived(source.kind === "group" ? "Open group chat" : source.kind === "worker" ? "Open thread" : "Open project chat");
  let page = $state.raw<HistoryPage>();
  let before = $state(2);
  let after = $state(3);
  let loading = $state(false);
  let failed = $state(false);
  let feed = $state<HTMLDivElement>();
  let panel: HTMLElement;
  let mounted = false;
  let pending = false;
  const visible = $derived(page && page.index >= 0 ?
    page.rows.slice(Math.max(0, page.index - before), page.index + after + 1) : []);
  const earlier = $derived(page && (page.more || page.index > before));
  const later = $derived(page && page.index + after + 1 < page.rows.length);
  const moved = $derived(source.kind === "group" && source.generation > 1);

  function original() {
    const anchor = feed?.querySelector<HTMLElement>(".anchor");
    if (!feed || !anchor) return;
    const top = anchor.getBoundingClientRect().top - feed.getBoundingClientRect().top;
    feed.scrollTop += top - Math.max(0, (feed.clientHeight - anchor.offsetHeight) / 2);
  }

  async function load(limit?: number) {
    if (!mounted || !card.source_item || moved) return;
    if (loading) { pending = true; return; }
    loading = true;
    failed = false;
    try {
      const next = await historyAround(source, card.source_item, () => mounted, limit);
      if (!next || !mounted) return;
      const first = !page || page.index < 0;
      const anchor = feed?.querySelector<HTMLElement>(".anchor");
      const top = anchor?.getBoundingClientRect().top;
      page = next;
      await tick();
      if (!mounted) return;
      if (first) original();
      else if (top !== undefined && feed) {
        const now = feed.querySelector<HTMLElement>(".anchor")?.getBoundingClientRect().top;
        if (now !== undefined) feed.scrollTop += now - top;
      }
    } catch {
      if (mounted) { page = undefined; failed = true; }
    } finally {
      loading = false;
      if (pending && mounted) { pending = false; void load(page?.limit); }
    }
  }

  async function older() {
    if (!page || loading) return;
    if (page.index <= before && page.more) await load(page.limit * 2);
    if (!mounted || !feed) return;
    const height = feed.scrollHeight;
    const top = feed.scrollTop;
    before += 20;
    await tick();
    if (feed) {
      feed.scrollTop = top + feed.scrollHeight - height;
      if (!earlier) feed.focus({ preventScroll: true });
    }
  }

  async function newer() {
    if (!page || loading) return;
    if (!later) await load(page.limit);
    after += 20;
  }

  onMount(() => {
    mounted = true;
    panel.focus({ preventScroll: true });
    void load();
    // Events are hints only. Re-read the verified snapshot instead of appending
    // event text. Coalesce notifications that arrive during a slow read.
    const refresh = () => { if (mounted) void load(page?.limit); };
    const stop = source.kind === "group" ? onEvent<ChatEvent>("chat-event", e => {
      if (e.chat_id === source.id && (e.kind === "finished" || e.kind === "changed")) refresh();
    }) : onEvent<ThreadEvent>("thread-event", e => {
      if (e.kind !== "item" && e.kind !== "item_updated") return;
      if (e.item.kind !== "user" && e.item.kind !== "assistant") return;
      if (e.thread_id === source.id || (source.kind !== "worker" && e.project_id === source.project &&
          (e.thread_kind === "coordinator" || e.thread_kind === "reviewer"))) refresh();
    });
    return () => {
      mounted = false;
      void stop.then(off => off());
    };
  });

  const day = (at: number) => new Date(at).toLocaleDateString(undefined, { weekday: "long", month: "long", day: "numeric", year: "numeric" });
  const time = (at: number) => new Date(at).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", hour12: false });
</script>

<section class="reader" class:compact bind:this={panel} aria-label="Original conversation" tabindex="-1">
  <header>
    <div class="row label">
      {#if compact}
        <button class="ghost back" onclick={close}><Icon name="back" size={19} />Back to board</button>
        <span class="grow"></span>Original conversation
      {:else}
        <Icon name="chat" size={17} />Original conversation<span class="grow"></span><kbd>Esc</kbd>
        <button class="ghost close" aria-label="Close conversation" onclick={close}><Icon name="close" size={19} /></button>
      {/if}
    </div>
    <h2>{card.title}</h2>
    <div class="where">{projectName} &nbsp;/&nbsp; {source.kind === "group" ? "Group chat · " : ""}{source.title}</div>
  </header>
  {#if page && page.index >= 0}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users need a stop to scroll history.) -->
    <div class="feed" bind:this={feed} tabindex="0" role="region" aria-label="Conversation history" aria-busy={loading}>
      {#if earlier}
        <button class="history ghost" aria-disabled={loading} onclick={older}><Icon name="up" />Earlier messages</button>
      {/if}
      {#each visible as row, i (row.id)}
        {@const anchor = row.id === card.source_item && row.owner === source.id}
        {#if i === 0 || day(visible[i-1].at) !== day(row.at)}
          <div class="date">{day(row.at)}</div>
        {/if}
        <div class="msg" class:anchor>
          <div class="row speaker">
            <b>{row.speaker}</b>
            <time datetime={new Date(row.at).toISOString()}>{time(row.at)}</time>
            {#if anchor}<span class="original"><Icon name="bookmark" size={13} />Original message</span>{/if}
          </div>
          <div class="words">{row.text || "No text in this message."}</div>
        </div>
      {/each}
      <button class="history ghost" aria-disabled={loading} onclick={newer}><Icon name="down" />{later ? "Later messages" : loading ? "Checking…" : "Check for replies"}</button>
    </div>
  {:else}
    <div class="notice" role="status">
      {#if loading}
        Loading conversation…
      {:else if moved}
        <Icon name="none" size={22} /><strong>Conversation unavailable</strong>
        This chat changed projects. Its messages can’t be separated by project.
      {:else if failed}
        <Icon name="none" size={22} /><strong>Conversation unavailable</strong>
        The conversation may have moved, been deleted or be unavailable on this device.
        <button onclick={() => load()}>Try again</button>
      {:else if page?.more}
        <strong>Looking for an older message</strong>
        <button onclick={() => load(page!.limit * 2)}>Search earlier messages</button>
      {:else}
        <Icon name="none" size={22} /><strong>Original message unavailable</strong>
        {card.source_item ? "We couldn’t find this message." : "This card links to a conversation without a message."}
        You can still open the conversation.
      {/if}
    </div>
  {/if}
  {#if !failed}
    <footer class="row">
      {#if page && page.index >= 0}
        <button class="ghost jump" onclick={original}><Icon name="aim" />Jump to original</button>
      {/if}
      <span class="grow"></span><button onclick={jump}>{action}<Icon name="jump" /></button>
    </footer>
  {/if}
</section>

<style>
  .reader { display: flex; flex-direction: column; min-height: 0; min-width: 0; flex: 0 0 clamp(360px, 31%, 440px); border: 1px solid var(--border); border-radius: 10px; overflow: auto; background: var(--surface); overflow-wrap: anywhere; }
  .reader:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
  header { padding: 15px 20px 16px; border-bottom: 1px solid var(--border); }
  .label, .where { color: var(--muted); font-size: 13px; }
  .label { font-weight: 540; gap: 7px; }
  button, .original { display: inline-flex; justify-content: center; align-items: center; gap: 6px; font-size: 13px; font-weight: 530; }
  .close { padding: 4px; margin-right: -6px; color: var(--text); }
  kbd { font: 400 11px var(--font); border: 1px solid var(--border); border-radius: 4px; padding: 1px 4px; }
  h2 { font-size: 18px; line-height: 1.33; font-weight: 650; margin: 8px 0 4px; letter-spacing: -.4px; max-height: 4em; overflow: auto; }
  .feed { flex: 1; min-height: 130px; overflow: auto; overflow-anchor: none; overscroll-behavior: contain; padding: 0 17px; display: flex; flex-direction: column; justify-content: space-between; }
  .feed > * { flex: none; }
  .history, .jump, .back { color: var(--accent); padding-inline: 3px; }
  .history { font-size: 12.5px; padding-block: 12px; gap: 4px; }
  .date { display: flex; align-items: center; gap: 13px; font-size: 12px; color: var(--muted); font-weight: 510; margin: 6px 9px; }
  .date::before, .date::after { content: ""; height: 1px; background: var(--border); flex: 1; }
  .msg { font-size: var(--text-size, 15px); line-height: 1.47; padding: 8px 12px; }
  .speaker { font-size: 13px; gap: 8px; margin-bottom: 4px; flex-wrap: wrap; }
  .speaker b { font-weight: 640; }
  time { font-size: 12px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .words { white-space: pre-wrap; }
  .anchor { padding-block: 13px; background: color-mix(in srgb,var(--accent) 9%,var(--surface)); box-shadow: inset 3px 0 var(--accent); border-radius: 5px 8px 8px 5px; margin: 4px 0; }
  .original { margin-left: auto; font-size: 12px; color: var(--accent); font-weight: 620; gap: 4px; }
  footer { padding: 13px 16px; border-top: 1px solid var(--border); background: color-mix(in srgb,var(--bg) 50%,var(--surface)); }
  footer button { padding: 7px 9px; }
  .notice { margin: auto; max-width: 320px; padding: 22px; display: flex; flex-direction: column; align-items: center; gap: 9px; text-align: center; text-wrap: balance; color: var(--muted); }
  .notice strong { font-size: 16px; color: var(--text); }
  .compact { position: absolute; inset: 0; z-index: 2; border: 0; border-radius: 0; }
  .compact header { padding: 4px 16px 13px; }
  .compact .feed { padding-inline: 10px; }
  .compact button { min-height: 44px; }
  .compact .back { font-size: 14px; padding-left: 0; flex: none; }
  .compact .label { font-size: 12.5px; text-align: right; }
  .compact footer { padding: 10px 12px max(10px, env(safe-area-inset-bottom)); }
  @media (max-width: 380px) {
    footer { gap: 1px; }
    footer button { padding-inline: 4px; }
    .speaker { gap: 5px; }
  }
</style>
