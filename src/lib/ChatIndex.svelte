<script lang="ts">
  // The project chat's own index: one line per question (from Council's Index), and a search over every
  // message in the chat. Picking a line jumps to that message.
  import { api, type IndexTopic, type Item } from "./api.svelte";
  import { openLayer } from "./layers";
  import { workerUpdate } from "./workerUpdates";

  let { projectId, items, seatIds, coordinatorId, onJump, onClose }: {
    projectId: string; items: Item[]; seatIds: string[]; coordinatorId?: string;
    onJump: (itemId: string) => void; onClose: () => void;
  } = $props();

  let q = $state("");
  let topics = $state<IndexTopic[]>([]);
  let input: HTMLInputElement | undefined = $state();
  let root: HTMLElement;
  const opener = document.activeElement as HTMLElement | null;

  $effect(() => {
    const ids = seatIds;
    let active = true;
    void api
      .indexList({ project_id: projectId, limit: 2000 })
      .then((d) => { if (active) topics = d.items.filter((t) => t.source_kind === "thread" && ids.includes(t.source_id)); })
      .catch(() => { if (active) topics = []; });
    return () => { active = false; };
  });
  $effect(() => {
    input?.focus();
  });
  $effect(() => openLayer({ close: () => onClose(), opener, within: root }));

  const words = $derived(q.toLowerCase().split(/\s+/).filter(Boolean));
  const has = (s: string) => words.every((w) => s.toLowerCase().includes(w));
  const byId = $derived(new Map(items.map((i) => [i.id, i])));

  // The question each topic came from (its item, else the nearest of your messages before it).
  const mine = $derived(items.filter(i => i.kind === "user"));
  function itemFor(t: IndexTopic): string | null {
    if (t.item_id && byId.has(t.item_id)) return t.item_id;
    let lo = 0, hi = mine.length;
    while (lo < hi) {
      const mid = Math.floor((lo + hi) / 2);
      if (mine[mid].created_at <= t.created_at) lo = mid + 1;
      else hi = mid;
    }
    return mine[lo - 1]?.id ?? null;
  }

  const shownTopics = $derived(topics.filter((t) => !words.length || has(`${t.title} ${t.category} ${t.tags.join(" ")}`)));
  const indexed = $derived(new Set(topics.map(itemFor).filter(Boolean)));
  // Without a search: your messages that aren't indexed yet. With one: every matching message.
  // Worker notices have their own limit, so a burst of them never pushes out what you or a seat wrote.
  const messages = $derived.by(() => {
    const found: Item[] = [];
    let replies = 200;
    let notices = words.length ? 200 : 0;
    for (let k = items.length - 1; k >= 0 && (replies || notices); k--) {
      const i = items[k];
      const reply = i.kind === "user" || i.kind === "assistant";
      if (!(reply ? replies : notices) || !i.text.trim()) continue;
      if (!(words.length ? has(i.text) : i.kind === "user" && !indexed.has(i.id))) continue;
      if (reply) replies--;
      else if (workerUpdate(i, coordinatorId)) notices--;
      else continue;
      found.push(i);
    }
    return found;
  });

  function snippet(text: string): string {
    const t = text.replace(/\s+/g, " ").trim();
    if (!words.length) return t.slice(0, 140);
    const at = t.toLowerCase().indexOf(words[0]);
    const start = Math.max(0, at - 50);
    return (start > 0 ? "…" : "") + t.slice(start, start + 160) + (start + 160 < t.length ? "…" : "");
  }
  function when(ms: number): string {
    const d = new Date(ms);
    return d.toDateString() === new Date().toDateString() ? d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) : d.toLocaleDateString([], { month: "short", day: "numeric" });
  }
  function jump(id: string | null) {
    if (id) onJump(id);
  }
</script>

<div class="cindex card" bind:this={root}>
  <div class="row">
    <input bind:this={input} type="search" class="grow" placeholder="Search this chat…" bind:value={q} aria-label="Search this chat" />
    <button class="ghost" onclick={onClose} aria-label="Close index" title="Close (Esc)">×</button>
  </div>
  <div class="list">
    {#if shownTopics.length}
      <div class="small muted h">Questions ({shownTopics.length})</div>
      {#each shownTopics as t (t.id)}
        {@const id = itemFor(t)}
        <button class="ghost line" onclick={() => jump(id)} disabled={!id} title={t.tags.length ? t.tags.join(", ") : t.title}>
          <span class="t grow">{t.title}</span>{#if t.category}<span class="cat small">{t.category}</span>{/if}<span class="small muted when">{when(t.created_at)}</span>
        </button>
      {/each}
    {/if}
    {#if messages.length}
      <div class="small muted h">{words.length ? `Messages (${messages.length})` : "Not indexed yet"}</div>
      {#each messages as i (i.id)}
        <button class="ghost line msg" onclick={() => jump(i.id)}>
          <span class="small muted who">{i.kind === "user" ? "You" : i.label}</span><span class="t grow">{snippet(i.text)}</span><span class="small muted when">{when(i.created_at)}</span>
        </button>
      {/each}
    {/if}
    {#if !shownTopics.length && !messages.length}
      <p class="small muted">{words.length ? "Nothing in this chat matches." : "No questions yet."}</p>
    {/if}
  </div>
</div>

<style>
  .cindex { display: flex; flex-direction: column; gap: 6px; padding: 8px; flex: none; }
  .list { overflow: auto; max-height: min(40vh, 360px); display: flex; flex-direction: column; }
  .h { margin: 6px 4px 2px; text-transform: uppercase; letter-spacing: 0.04em; font-size: 11px; }
  .line { display: flex; gap: 8px; align-items: baseline; text-align: left; padding: 4px 6px; border-radius: 6px; min-width: 0; }
  .line:hover { background: var(--hover); }
  .t { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .cat { background: var(--hover); border-radius: 999px; padding: 0 7px; white-space: nowrap; }
  .when { white-space: nowrap; }
  .who { white-space: nowrap; min-width: 3.5em; }
</style>
