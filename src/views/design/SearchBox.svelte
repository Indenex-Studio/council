<script lang="ts">
  // Search over the open snapshot and what people wrote. A combobox: focus stays in the field.
  import { tick } from "svelte";
  import { covered } from "../../lib/layers";
  import { buildIndex, indexEntries, search, type Hit } from "../../lib/design/search";
  import type { Studio } from "../../lib/design/studio.svelte";
  let { studio }: { studio: Studio } = $props();
  const uid = $props.id();
  let input: HTMLInputElement;
  let box: HTMLDivElement;
  let list = $state<HTMLDivElement>();
  let query = $state("");
  let open = $state(false);
  let active = $state(0);

  // Built when somebody first looks for something, then kept until another version is opened.
  let wanted = $state(false);
  const index = $derived(wanted && studio.snapshot ? buildIndex(studio.snapshot) : null);
  const written = $derived(wanted ? indexEntries(studio.state.entries, id => studio.title(id)) : null);
  const groups = $derived(index && written && open ? search([index, written], query) : []);
  const hits = $derived(groups.flatMap(g => g.hits));
  const showing = $derived(open && !!query.trim());
  const optionId = (i: number) => `${uid}-o${i}`;
  $effect(() => { void query; active = 0; });

  function close() { open = false; }
  function choose(hit: Hit) {
    close();
    if (hit.group === "decision") studio.go({ tab: "decisions", subject: hit.open });
    else if (hit.open) studio.openId(hit.open, hit.anchor);
    input.blur();
  }
  function move(to: number) {
    if (!hits.length) return;
    active = (to + hits.length) % hits.length;
    void tick().then(() => list?.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: "nearest" }));
  }
  function key(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (!open) open = true; else move(active + (e.key === "ArrowDown" ? 1 : -1));
    } else if (e.key === "Enter" && showing && hits[active]) {
      e.preventDefault();
      choose(hits[active]);
    } else if (e.key === "Escape" && (showing || query)) {
      // The first Escape closes the results, the next one empties the field.
      e.preventDefault();
      if (showing) close(); else query = "";
    }
  }
  function shortcut(e: KeyboardEvent) {
    if (e.key !== "/" || e.ctrlKey || e.metaKey || e.altKey || e.defaultPrevented) return;
    const at = e.target instanceof Element ? e.target : null;
    if (at?.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])") || covered(box)) return;
    e.preventDefault();
    input.focus();
    input.select();
  }
</script>

<svelte:window onkeydown={shortcut} />
<div class="search" bind:this={box} onfocusout={e => { if (!box.contains(e.relatedTarget as Node | null)) close(); }}>
  <input bind:this={input} bind:value={query} type="text" role="combobox" aria-label="Search the design" aria-expanded={showing} aria-controls="{uid}-list" aria-autocomplete="list"
    aria-activedescendant={showing && hits[active] ? optionId(active) : undefined} placeholder="Search items, pages, notes…" title="Press / to search" autocomplete="off" spellcheck="false" enterkeyhint="go"
    onfocus={() => { wanted = true; open = true; }} oninput={() => (open = true)} onclick={() => (open = true)} onkeydown={key} />
  {#if query}<button class="ghost clear" aria-label="Clear the search" onclick={() => { query = ""; input.focus(); }}>×</button>{:else}<kbd aria-hidden="true">/</kbd>{/if}
  <!-- Keeps the field focused while the list is used with a mouse. -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="results" hidden={!showing} onmousedown={e => e.preventDefault()}>
    <div id="{uid}-list" role="listbox" aria-label="Results" bind:this={list}>
      {#each groups as g, gi (g.group)}
        {@const first = groups.slice(0, gi).reduce((n, x) => n + x.hits.length, 0)}
        <div role="group" aria-labelledby="{uid}-g{gi}">
          <div class="name" id="{uid}-g{gi}">{g.name}{#if g.total > g.hits.length}<span> {g.hits.length} of {g.total}</span>{/if}</div>
          {#each g.hits as h, i (h.key)}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <div class="hit" role="option" tabindex="-1" id={optionId(first + i)} aria-selected={active === first + i} onclick={() => choose(h)} onmousemove={() => (active = first + i)}>
              <span class="line"><strong>{h.title}</strong>{#if h.detail}<span class="detail">{h.detail}</span>{/if}</span>
              {#if h.snippet}<span class="snippet">{#each h.snippet as p}{#if p.match}<mark>{p.text}</mark>{:else}{p.text}{/if}{/each}</span>{/if}
            </div>
          {/each}
        </div>
      {/each}
    </div>
    {#if showing && !hits.length}<p>Nothing in this version matches “{query.trim()}”.</p>{/if}
  </div>
  <span class="live" role="status">{showing ? (hits.length ? `${groups.reduce((n, g) => n + g.total, 0)} results` : "No results") : ""}</span>
</div>

<style>
  .search { position: relative; flex: 0 1 300px; min-width: 160px; }
  input { width: 100%; min-height: 38px; padding: 0 38px 0 14px; border-radius: 12px; font-size: 15px; background: var(--surface); border: 1px solid var(--border); }
  input::placeholder { color: var(--muted); opacity: 1; }
  kbd { position: absolute; right: 11px; top: 9px; font-size: 12px; line-height: 18px; padding: 0 6px; border: 1px solid var(--border); border-radius: 5px; color: var(--muted); pointer-events: none; }
  .clear { position: absolute; right: 4px; top: 4px; width: 30px; height: 30px; padding: 0; font-size: 18px; color: var(--muted); }
  .results { position: absolute; z-index: 30; right: 0; top: calc(100% + 8px); width: max(100%, min(600px, 90cqw)); max-height: min(68vh, 640px); overflow: auto; background: var(--surface); border: 1px solid var(--border); border-radius: 14px; padding: 8px; box-shadow: 0 14px 40px color-mix(in srgb, black 22%, transparent); }
  .name { padding: 12px 12px 5px; font-size: 13px; font-weight: 600; color: var(--muted); }
  .name span { font-weight: 400; margin-left: 4px; }
  .hit { padding: 9px 12px; border-radius: 9px; cursor: pointer; scroll-margin: 40px; }
  .hit[aria-selected="true"] { background: var(--selected); }
  .line { display: flex; gap: 4px 12px; align-items: baseline; flex-wrap: wrap; font-size: 15px; }
  .line strong { font-weight: 600; overflow-wrap: anywhere; }
  .detail { color: var(--muted); font-size: 13.5px; }
  .snippet { display: block; color: var(--muted); font-size: 14px; line-height: 1.5; margin-top: 2px; overflow-wrap: anywhere; }
  mark { background: none; color: var(--text); font-weight: 650; text-decoration: underline; text-decoration-color: var(--accent); text-underline-offset: 3px; }
  p { margin: 14px 12px; color: var(--muted); }
  .live { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  @media (forced-colors: active) { .hit[aria-selected="true"] { outline: 2px solid Highlight; } }
  @container (max-width: 1020px) {
    .search { flex: 1 1 110px; min-width: 110px; margin-bottom: 10px; }
    .results { left: 0; right: 0; width: auto; }
    input { font-size: 16px; }
  }
</style>
