<script lang="ts">
  // The studio's places in one quiet row: the ones used most directly, the others in two short menus.
  import { tick } from "svelte";
  import { FREE, GROUPS, TABS, type Studio, type Tab } from "../../lib/design/studio.svelte";
  import { openLayer } from "../../lib/layers";

  let { studio }: { studio: Studio } = $props();
  let bar = $state<HTMLElement>(), opened = $state<string | null>(null), opener: HTMLButtonElement | undefined;
  const name = (t: Tab) => TABS.find(([id]) => id === t)![1];
  // Without imported files only the plan has something to show.
  const groups = $derived(GROUPS.map(g => ({ ...g, tabs: g.tabs.filter(t => studio.snapshot || FREE.includes(t)) })).filter(g => g.tabs.length));
  const here = $derived<Tab>(!studio.snapshot && !FREE.includes(studio.place.tab) ? "home" : studio.place.tab);
  $effect(() => { if (opened) return openLayer({ close: () => (opened = null), opener }); });

  function toggle(group: string, button: HTMLButtonElement, focus = false) {
    opener = button;
    opened = opened === group && !focus ? null : group;
    if (focus) void tick().then(() => (button.nextElementSibling?.querySelector<HTMLElement>("[aria-current]") ?? button.nextElementSibling?.querySelector("button"))?.focus());
  }
  function go(tab: Tab) {
    // The menu goes away with the item, so its button keeps the focus.
    if (opened) { opened = null; opener?.focus({ preventScroll: true }); }
    studio.go({ tab });
  }
  /** Left and right along the row, up and down in a menu. */
  function arrows(e: KeyboardEvent) {
    const at = e.target as HTMLElement, menu = at.closest(".menu");
    if (!menu && e.key === "ArrowDown" && at.hasAttribute("aria-expanded")) { e.preventDefault(); toggle(at.dataset.group!, at as HTMLButtonElement, true); return; }
    const step = e.key === (menu ? "ArrowDown" : "ArrowRight") ? 1 : e.key === (menu ? "ArrowUp" : "ArrowLeft") ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const all = [...(menu ?? bar!).querySelectorAll<HTMLElement>(menu ? "button" : ".top")];
    all[(all.indexOf(at) + step + all.length) % all.length]?.focus();
  }
  function away(e: Event) { if (opened && e.target instanceof Node && !opener?.parentElement?.contains(e.target)) opened = null; }
</script>

<svelte:window onpointerdown={away} onfocusin={away} />
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<nav aria-label="Design" bind:this={bar} onkeydown={arrows}>
  {#each groups as g}
    {#if g.name}
      {@const open = g.tabs.includes(here)}
      <div>
        <button class="top" class:active={open} data-group={g.name} aria-current={open ? "true" : undefined} aria-expanded={opened === g.name} onclick={e => toggle(g.name!, e.currentTarget)}>{#if open}<span class="group">{g.name}</span>{name(here)}{:else}{g.name}{/if}
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg></button>
        {#if opened === g.name}
          <div class="menu">{#each g.tabs as t}<button class:active={t === here} aria-current={t === here ? "page" : undefined} onclick={() => go(t)}>{name(t)}</button>{/each}</div>
        {/if}
      </div>
    {:else}
      <button class="top" class:active={g.tabs[0] === here} aria-current={g.tabs[0] === here ? "page" : undefined} onclick={() => go(g.tabs[0])}>{name(g.tabs[0])}</button>
    {/if}
  {/each}
</nav>

<style>
  nav { display: flex; gap: 26px; min-width: 0; margin-right: auto; }
  div { position: relative; }
  button { border: none; background: none; }
  .top { display: flex; align-items: center; min-height: 52px; padding: 2px 0 0; border-radius: 0; border-bottom: 2px solid transparent; color: var(--muted); font-size: 15px; font-weight: 550; white-space: nowrap; }
  .top:hover { color: var(--text); background: none; }
  .top.active { color: var(--text); border-bottom-color: var(--accent); }
  .top:focus-visible { outline-offset: -4px; border-radius: 8px; }
  .group { color: var(--muted); font-weight: 450; }
  .group::after { content: "/"; margin: 0 6px; }
  svg { width: 15px; height: 15px; margin-left: 4px; fill: none; stroke: currentColor; stroke-width: 2; stroke-linecap: round; stroke-linejoin: round; }
  .menu { position: absolute; z-index: 30; top: calc(100% + 4px); left: -14px; display: grid; gap: 2px; width: 190px; padding: 6px; background: var(--surface); border: 1px solid var(--border); border-radius: 12px; box-shadow: 0 6px 20px #0002; }
  .menu button { min-height: 38px; padding: 0 12px; border-radius: 8px; text-align: left; font-size: 14.5px; }
  .menu button:hover { background: var(--hover); }
  .menu .active { background: var(--selected); font-weight: 600; }
  @container (max-width: 1020px) {
    nav { gap: 24px; width: 100%; margin-bottom: 8px; }
    .top { min-height: 46px; font-size: 14px; }
    .group { display: none; }
    div:last-child .menu { left: auto; right: 0; }
  }
  @container (max-width: 480px) { nav { flex-wrap: wrap; gap: 0 10px; justify-content: space-between; } }
</style>
