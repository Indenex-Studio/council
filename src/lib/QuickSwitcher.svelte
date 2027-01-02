<script lang="ts">
  import { app, type View } from "./state.svelte";
  import { chat } from "./chat.svelte";
  import { artifacts } from "./artifacts.svelte";

  interface Entry { label: string; hint: string; view: View; chatId?: string | null; artifactId?: string }
  let query = $state("");
  let index = $state(0);
  let input: HTMLInputElement | undefined = $state();

  // Projects, threads and artifacts join this list as they arrive (milestones 4 and 5).
  const entries = $derived<Entry[]>([
    { label: "Ask", hint: "New chat", view: { kind: "ask" }, chatId: null },
    { label: "Assistant", hint: "Ask about any project", view: { kind: "assistant" } },
    { label: "Check setup", hint: "CLIs and accounts", view: { kind: "settings", section: "accounts" } },
    { label: "Settings", hint: "Accounts, paths, limits", view: { kind: "settings" } },
    { label: "Artifacts", hint: "All artifacts", view: { kind: "artifacts" } },
    ...chat.recent.map((c) => ({ label: c.title || "Untitled", hint: c.kind === "group" ? "Group chat" : "Chat", view: { kind: "ask" } as View, chatId: c.id })),
    ...artifacts.list.map((a) => ({ label: a.title, hint: "Artifact", view: app.view, artifactId: a.id })),
  ]);
  const shown = $derived(entries.filter((e) => fuzzy(query, e.label)));

  function fuzzy(q: string, s: string): boolean {
    q = q.toLowerCase();
    s = s.toLowerCase();
    let i = 0;
    for (const c of s) if (c === q[i]) i++;
    return i === q.length;
  }
  async function pick(e: Entry | undefined) {
    if (!e) return;
    // An artifact opens beside the current view, which stays.
    const may = e.artifactId !== undefined || !app.mayLeave || app.mayLeave();
    if (may !== true && !await may) {
      app.switcherOpen = false;
      return;
    }
    app.view = e.view;
    if (e.chatId !== undefined) void chat.open(e.chatId);
    if (e.artifactId) artifacts.show(e.artifactId);
    app.switcherOpen = false;
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === "ArrowDown") { index = Math.min(shown.length - 1, index + 1); e.preventDefault(); }
    else if (e.key === "ArrowUp") { index = Math.max(0, index - 1); e.preventDefault(); }
    else if (e.key === "Enter") {
      e.preventDefault(); // or the same press would answer a question that opens now
      void pick(shown[index]);
    }
  }
  $effect(() => { input?.focus(); });
  $effect(() => { void query; index = 0; });
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="backdrop" onclick={() => (app.switcherOpen = false)}>
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="box" role="dialog" aria-label="Quick switcher" tabindex="-1" onclick={(e) => e.stopPropagation()}>
    <input bind:this={input} type="text" placeholder="Jump to…" bind:value={query} onkeydown={onKey} aria-label="Search" />
    <ul role="listbox">
      {#each shown as e, i (e.label + (e.chatId ?? "") + (e.artifactId ?? ""))}
        <li role="option" aria-selected={i === index}>
          <button class="ghost opt" class:on={i === index} onclick={() => pick(e)} onmouseenter={() => (index = i)}>
            <span>{e.label}</span><span class="muted small">{e.hint}</span>
          </button>
        </li>
      {/each}
      {#if shown.length === 0}<li class="muted small none">Nothing matches.</li>{/if}
    </ul>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.25); display: grid; justify-items: center; align-items: start; padding-top: 14vh; z-index: 50; }
  .box { width: min(560px, 90vw); background: var(--surface); border: 1px solid var(--border); border-radius: 10px; box-shadow: 0 12px 40px rgba(0, 0, 0, 0.25); padding: 8px; }
  .box input { font-size: 15px; padding: 9px 10px; }
  ul { list-style: none; margin: 6px 0 0; padding: 0; max-height: 50vh; overflow: auto; }
  .opt { width: 100%; display: flex; justify-content: space-between; border: none; text-align: left; padding: 7px 10px; }
  .opt.on { background: var(--selected); }
  .none { padding: 8px 10px; }
</style>
