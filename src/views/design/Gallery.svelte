<script lang="ts">
  // Pictures and videos: a wall to browse, and one opened large with its versions, decision and notes.
  import type { Project } from "../../lib/api.svelte";
  import Picture from "../../lib/design/Picture.svelte";
  import { decisions, history, pictureState } from "../../lib/design/decisions";
  import { filterMedia, mark, MARKS, markText, ROLES, usage, type Mark, type MediaFilter } from "../../lib/design/gallery";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { Media } from "../../lib/design/types";
  import GalleryPicture from "./GalleryPicture.svelte";

  let { studio, project }: { studio: Studio; project: Project } = $props();
  const media = $derived(studio.snapshot?.media ?? []);
  const used = $derived(studio.snapshot ? usage(studio.snapshot) : new Map());
  const h = $derived(history(decisions(studio.snapshot, studio.state.entries)));
  const states = $derived(new Map(media.map(m => [m.id, pictureState(h, m)])));
  const markOf = (m: Media): Mark => mark(states.get(m.id)!);
  // svelte-ignore state_referenced_locally
  let f = $state<MediaFilter>(studio.recall("visuals.filter", { role: "", item: "", mark: "", text: "" }));
  // An item opened from elsewhere shows its pictures.
  const item = $derived(studio.record(studio.place.subject));
  const active = $derived({ ...f, item: item?.id ?? f.item });
  const found = $derived(filterMedia(media, active, used, markOf));
  const open = $derived(media.find(m => m.id === studio.place.subject));
  const items = $derived([...new Map(media.flatMap(m => used.get(m.id) ?? []).map(r => [r.id, r])).values()].sort((a, b) => a.title.localeCompare(b.title)));
  const roles = $derived((Object.keys(ROLES) as Media["role"][]).filter(r => media.some(m => m.role === r)));
  const PAGE = 48;
  let limit = $state(PAGE);
  const set = (more: Partial<MediaFilter>) => {
    f = { ...active, ...more };
    limit = PAGE;
    studio.remember("visuals.filter", f);
    if (item) studio.go({ tab: "visuals" });
  };
  const step = (by: 1 | -1) => {
    const list = open && found.includes(open) ? found : media, i = list.indexOf(open!);
    if (list.length > 1) studio.go({ tab: "visuals", subject: list[(i + by + list.length) % list.length].id });
  };
</script>

{#if open}
  {@const list = found.includes(open) ? found : media}
  {#key open.id + open.sha256}
    <GalleryPicture {studio} {project} media={open} {used} {h} at={list.indexOf(open) + 1} of={list.length} onstep={step} />
  {/key}
{:else}
  <h2>Visuals</h2>
  <p class="lead">Concept art and pictures from the game. An approved concept isn't an approved result: the two are judged apart.</p>
  {#if studio.place.subject && !item}<p class="gone" role="status">That picture isn't in the open files.</p>{/if}
  {#if !media.length}
    <p>No pictures or videos came with these files. Add art, screenshots or clips to the folder and import it again.</p>
  {:else}
    <div class="filters" role="search" aria-label="Pictures">
      <input type="text" placeholder="Search pictures" aria-label="Search pictures" value={f.text} oninput={e => set({ text: e.currentTarget.value })} />
      <select aria-label="Kind of picture" value={f.role} onchange={e => set({ role: e.currentTarget.value as MediaFilter["role"] })}>
        <option value="">All kinds</option>{#each roles as r}<option value={r}>{ROLES[r]}</option>{/each}<option value="game">Everything from the game</option>
      </select>
      <select aria-label="Item" value={active.item} onchange={e => set({ item: e.currentTarget.value })}>
        <option value="">All items</option>{#if item && !items.includes(item)}<option value={item.id}>{item.title}</option>{/if}{#each items as r}<option value={r.id}>{r.title}</option>{/each}
      </select>
      <select aria-label="Decision" value={f.mark} onchange={e => set({ mark: e.currentTarget.value as MediaFilter["mark"] })}>
        <option value="">Any decision</option><option value="waiting">Waiting for you</option>{#each Object.entries(MARKS) as [k, name]}<option value={k}>{name}</option>{/each}
      </select>
    </div>
    <p class="muted count" role="status">{found.length} of {media.length} {media.length === 1 ? "picture" : "pictures"}</p>
    <ul class="wall">
      {#each found.slice(0, limit) as m (m.id)}
        <li><button onclick={() => studio.go({ tab: "visuals", subject: m.id })}>
          <span class="art"><Picture {studio} media={m} /></span>
          <span class="name">{m.title}</span>
          <span class="muted what">{ROLES[m.role]}{m.kind === "video" ? ", video" : ""}</span>
          <span class="mark {markOf(m)}">{markText(states.get(m.id)!)}</span>
        </button></li>
      {/each}
    </ul>
    {#if !found.length}<p>{item ? `No picture of ${item.title} came with these files.` : "Nothing matches these filters."} <button onclick={() => set({ role: "", item: "", mark: "", text: "" })}>Show all pictures</button></p>{/if}
    {#if found.length > limit}<button class="more" onclick={() => (limit += PAGE)}>Show {Math.min(PAGE, found.length - limit)} more</button>{/if}
  {/if}
{/if}

<style>
  h2 { font-size: 26px; margin: 0; }
  .lead { margin: 6px 0 22px; font-size: 15.5px; max-width: 65ch; }
  .gone { color: var(--warn); }
  .filters { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 160px), 1fr)); gap: 10px; }
  .filters :is(input, select) { min-height: 40px; border-radius: 10px; min-width: 0; }
  .count { margin: 14px 0; font-size: 14px; }
  .wall { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 240px), 1fr)); gap: 22px; }
  .wall button { width: 100%; height: 100%; display: flex; flex-direction: column; align-items: flex-start; text-align: left; border: none; background: none; padding: 0; border-radius: 14px; font-size: 14px; }
  .art { display: block; width: 100%; aspect-ratio: 4 / 3; border-radius: 14px; overflow: hidden; border: 1px solid var(--border); margin-bottom: 10px; }
  .wall button:hover .art { border-color: var(--accent); }
  .name { font-size: 15.5px; font-weight: 600; }
  .mark { margin-top: 2px; }
  .mark.none { color: var(--muted); } .mark.approve { color: var(--ok); } .mark.reject { color: var(--bad); } .mark:is(.changed, .revise, .defer) { color: var(--warn); }
  .more { margin-top: 22px; min-height: 40px; }
  @container (max-width: 640px) { .wall { grid-template-columns: 1fr 1fr; gap: 16px; } }
</style>
