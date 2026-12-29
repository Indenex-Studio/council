<script lang="ts">
  // One design page: its text, its headings, the records it names, and a comparison with another version.
  import { onMount, untrack } from "svelte";
  import Markdown from "../../lib/Markdown.svelte";
  import Basis from "../../lib/design/Basis.svelte";
  import Picture from "../../lib/design/Picture.svelte";
  import { buildSnapshot } from "../../lib/design/adapt";
  import { blocks, compareLines, counts } from "../../lib/design/compare";
  import { headingAt, isExternal, mediaAt, pageAt, readPage, resolvePath } from "../../lib/design/pageLinks";
  import { plain } from "../../lib/design/search";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { Edge, Page, Snapshot } from "../../lib/design/types";
  let { studio, page, onleave }: { studio: Studio; page: Page; onleave: () => void } = $props();

  let root: HTMLElement;
  let article = $state<HTMLElement>();
  let notice = $state<string | null>(null);
  let current = $state<string | null>(null);
  // The page's name is already above the text, so a first heading that repeats it isn't drawn again.
  const first = $derived(/^\s*#\s+([^\n]+?)\s*(?:\n|$)/.exec(page.markdown));
  const repeats = $derived(!!first && !first[1].includes("](") && plain(first[1]) === plain(page.title));
  const read = $derived(readPage(repeats ? page.markdown.slice(first![0].length) : page.markdown));
  const headings = $derived(page.headings.filter((h, i) => !(i === 0 && h.level === 1 && plain(h.title) === plain(page.title))));
  const least = $derived(Math.min(...headings.map(h => h.level)));
  const day = $derived(page.date && !Number.isNaN(Date.parse(page.date)) ? new Date(page.date).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" }) : page.date);

  // ---- headings and links, once the text is drawn
  let heading: HTMLElement;
  let anchors = new Map<string, HTMLElement>();
  $effect(() => {
    if (!article) return;
    const { links } = read;
    anchors = new Map();
    let next = 0;
    if (repeats && plain(page.headings[0]?.title ?? "") === plain(page.title)) { anchors.set(page.headings[0].id, heading); next = 1; }
    for (const el of article.querySelectorAll<HTMLElement>(".md :is(h1, h2, h3, h4, h5, h6)")) {
      const title = plain(el.textContent ?? "").replace(/[_\s]+/g, "");
      const at = page.headings.findIndex((h, i) => i >= next && plain(h.title).replace(/[_\s]+/g, "") === title);
      if (at < 0) continue;
      next = at + 1;
      el.tabIndex = -1;
      anchors.set(page.headings[at].id, el);
    }
    // The renderer leaves only web addresses in place. The others get their target back as plain data.
    article.querySelectorAll<HTMLElement>(".md a").forEach((a, i) => {
      const href = links[i];
      if (href === undefined) return;
      a.dataset.target = href;
      if (!isExternal(href)) { a.setAttribute("role", "link"); a.removeAttribute("href"); a.tabIndex = 0; a.title = href.startsWith("#") ? "" : resolvePath(page.path, href).path; }
    });
  });
  const later = (fn: () => void) => { const id = requestAnimationFrame(() => requestAnimationFrame(fn)); return () => cancelAnimationFrame(id); };
  function show(id: string) {
    const el = anchors.get(headingAt(page, id)?.id ?? id);
    if (!el) return false;
    el.scrollIntoView?.({ block: "start" });
    el.focus({ preventScroll: true });
    el.classList.remove("flash");
    void el.offsetWidth;
    el.classList.add("flash");
    return true;
  }
  function open(anchor: string) {
    if (comparing) comparing = "";
    if (studio.place.anchor === anchor) later(() => show(anchor));
    else studio.go({ tab: "library", subject: page.id, anchor });
  }
  function click(e: MouseEvent) {
    const a = (e.target as HTMLElement).closest<HTMLElement>(".md a");
    if (!a || a.dataset.target === undefined) return;
    e.preventDefault();
    const href = a.dataset.target;
    if (isExternal(href)) { notice = `The address was copied: ${href}`; return; } // lib/Markdown.svelte copies it.
    e.stopPropagation();
    const { path, anchor } = resolvePath(page.path, href);
    const to = path === page.path ? page : studio.snapshot && pageAt(studio.snapshot, path);
    if (to === page) {
      if (anchor && headingAt(page, anchor)) open(headingAt(page, anchor)!.id);
      else if (anchor) notice = `This page has no heading “${anchor}”.`;
      return;
    }
    if (to) return studio.go({ tab: "library", subject: to.id, anchor: anchor ? headingAt(to, anchor)?.id ?? anchor : undefined });
    const media = studio.snapshot && mediaAt(studio.snapshot, path);
    if (media) return studio.go({ tab: "visuals", subject: media.id });
    notice = `This link leads to ${path}, which isn't part of the import.`;
  }
  function key(e: KeyboardEvent) {
    const a = e.target as HTMLElement;
    if (e.key === "Enter" && a.matches(".md a[data-target]:not([href])")) { e.preventDefault(); a.click(); }
  }

  // ---- where the reader is
  const scroller = () => { for (let el = root?.parentElement; el; el = el.parentElement) if (el.scrollHeight > el.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(el).overflowY)) return el; };
  const memory = "library.read";
  $effect(() => {
    const { anchor } = studio.place;
    // After the studio has put its own scroll position back.
    return later(() => untrack(() => {
      if (anchor) { if (!show(anchor)) notice = "That heading isn't in this version of the page."; return; }
      const last = studio.recall<{ page: string; top: number } | null>(memory, null);
      const box = scroller();
      if (box) box.scrollTop = last?.page === page.id ? last.top : 0;
    }));
  });
  onMount(() => {
    let wait: ReturnType<typeof setTimeout> | undefined;
    const scrolled = (e: Event) => {
      const box = e.target;
      if (!(box instanceof HTMLElement) || !box.contains(root)) return;
      const edge = box.getBoundingClientRect().top + 90;
      let now: string | null = null;
      for (const [id, el] of anchors) { if (el.getBoundingClientRect().top > edge) break; now = id; }
      // The last parts of a page can't scroll up to the top.
      if (box.scrollTop > 0 && box.scrollTop + box.clientHeight >= box.scrollHeight - 2) now = [...anchors.keys()].at(-1) ?? now;
      current = now;
      clearTimeout(wait);
      wait = setTimeout(() => studio.remember(memory, { page: page.id, top: box.scrollTop }), 250);
    };
    document.addEventListener("scroll", scrolled, true);
    return () => { clearTimeout(wait); document.removeEventListener("scroll", scrolled, true); };
  });

  // ---- records this page is connected to
  const mentions = $derived.by(() => {
    const seen = new Map<string, Edge>();
    for (const e of [...(studio.out.get(page.id) ?? []), ...(studio.in.get(page.id) ?? [])]) {
      const id = e.from === page.id ? e.to : e.from;
      if (studio.byId.has(id) && (!seen.has(id) || e.basis === "source")) seen.set(id, e);
    }
    for (const r of studio.snapshot?.records ?? []) if (r.source.path === page.path) seen.set(r.id, { from: page.id, rel: "relatedTo", to: r.id, basis: "source", source: r.source });
    return [...seen].map(([id, edge]) => ({ id, edge, title: studio.title(id) })).sort((a, b) => Number(a.edge.basis !== "source") - Number(b.edge.basis !== "source") || a.title.localeCompare(b.title));
  });
  let allMentions = $state(false);

  // ---- another version
  const others = $derived(studio.state.revisions.filter(r => r.id !== studio.snapshot?.revision).sort((a, b) => b.imported_at - a.imported_at));
  let comparing = $state("");
  let other = $state.raw<Snapshot | null>(null);
  let problem = $state<string | null>(null);
  $effect(() => {
    const id = comparing;
    other = null;
    problem = null;
    if (!id) return;
    let live = true;
    untrack(() => buildSnapshot(studio.projectId, id, others.find(r => r.id === id)?.label ?? id)).then(s => { if (live) other = s; }, e => { if (live) problem = String(e); });
    return () => { live = false; };
  });
  const theirs = $derived(other && (other.pages.find(p => p.id === page.id) ?? other.pages.find(p => p.path === page.path) ?? null));
  const when = (id: string | undefined) => studio.state.revisions.find(r => r.id === id)?.imported_at ?? 0;
  const theirsIsOlder = $derived(when(comparing) <= when(studio.snapshot?.revision));
  const lines = $derived(theirs ? (theirsIsOlder ? compareLines(theirs.markdown, page.markdown) : compareLines(page.markdown, theirs.markdown)) : []);
  const total = $derived(counts(lines));
  const name = (id: string | undefined) => studio.state.revisions.find(r => r.id === id)?.label || id || "";
  const plural = (n: number, one: string, many = one + "s") => `${n} ${n === 1 ? one : many}`;
</script>

{#snippet contents()}
  <ul>
    {#each headings as h (h.id)}<li style:--depth={h.level - least}><button class:here={current === h.id} aria-current={current === h.id ? "location" : undefined} onclick={() => open(h.id)}>{plain(h.title)}</button></li>{/each}
  </ul>
{/snippet}
{#snippet records()}
  <ul>
    {#each allMentions ? mentions : mentions.slice(0, 12) as m (m.id)}<li><button onclick={() => studio.openId(m.id)}>{m.title}</button><Basis basis={m.edge.basis} source={m.edge.source} /></li>{/each}
  </ul>
  {#if mentions.length > 12 && !allMentions}<button class="ghost more" onclick={() => (allMentions = true)}>Show all {mentions.length}</button>{/if}
{/snippet}

<div class="reader" bind:this={root}>
  <button class="ghost back" onclick={onleave}><span aria-hidden="true">←</span> All pages</button>
  <header>
    <h2 bind:this={heading} tabindex="-1">{page.title}</h2>
    <p class="meta">{#if page.state}<Basis state={page.state} />{:else}<span>State not given</span>{/if}{#if page.system}<span>{page.system}</span>{/if}{#if page.owner}<span>{page.owner}</span>{/if}<span>{day ?? "Date not given"}</span></p>
    <p class="meta source"><span class="path">{page.path}</span><span>{studio.snapshot?.label}</span></p>
    {#if others.length}
      <label class="compare">Compare with
        <select bind:value={comparing}><option value="">no other version</option>{#each others as r}<option value={r.id}>{r.label || r.id}</option>{/each}</select>
      </label>
    {/if}
  </header>
  <div class="notice" role="status">{#if notice}<p>{notice} <button class="ghost" onclick={() => (notice = null)}>Close</button></p>{/if}</div>

  {#if comparing}
    <section class="diff" aria-label="Comparison">
      {#if problem}<div class="error-box">That version can't be read. {problem}</div>
      {:else if !other}<p class="muted">Opening the other version…</p>
      {:else if !theirs}<p>This page isn't in “{name(comparing)}”. It was added, removed or renamed between the two versions.</p>
      {:else}
        <p class="sum">From <strong>{theirsIsOlder ? name(comparing) : studio.snapshot?.label}</strong> to <strong>{theirsIsOlder ? studio.snapshot?.label : name(comparing)}</strong>:
          {total.added || total.removed ? `${plural(total.added, "line")} added, ${plural(total.removed, "line")} removed.` : "nothing in the text changed."}</p>
        {#each blocks(lines) as b}
          {#if b.skipped}
            {#if total.added || total.removed}<details><summary>{plural(b.skipped.length, "line")} without a change</summary>{#each b.skipped as l}<div class="line"><span class="sign"></span><span>{l.text || "\u00a0"}</span></div>{/each}</details>{/if}
          {:else}
            {#each b.lines as l}
              <div class="line {l.change}"><span class="sign">{#if l.change !== "same"}<span aria-hidden="true">{l.change === "added" ? "+" : "−"}</span><span class="hidden">{l.change === "added" ? "Added:" : "Removed:"}</span>{/if}</span><span>{#if l.pieces}{#each l.pieces as p}{#if p.changed}<b>{p.text}</b>{:else}{p.text}{/if}{/each}{:else}{l.text || "\u00a0"}{/if}</span></div>
            {/each}
          {/if}
        {/each}
      {/if}
    </section>
  {:else}
    <div class="columns" class:alone={!headings.length && !mentions.length}>
      <div class="text">
        {#if headings.length > 1}<details class="narrow"><summary>On this page</summary>{@render contents()}</details>{/if}
        <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
        <div bind:this={article} onclickcapture={click} onkeydown={key}>
          {#each read.parts as part}
            {#if "text" in part}<Markdown text={part.text} />
            {:else}
              {@const media = !isExternal(part.image) && studio.snapshot ? mediaAt(studio.snapshot, resolvePath(page.path, part.image).path) : undefined}
              {#if media}<figure><button aria-label="Open {media.title}" onclick={() => studio.go({ tab: "visuals", subject: media.id })}><Picture {studio} {media} fit="contain" /></button><figcaption>{part.alt || media.title}</figcaption></figure>
              {:else}<p class="absent">Picture not in the import: {part.alt || part.image}</p>{/if}
            {/if}
          {:else}<p class="muted">This page is empty.</p>{/each}
        </div>
        {#if mentions.length}<section class="narrow after"><h3>Records on this page</h3>{@render records()}</section>{/if}
      </div>
      {#if headings.length || mentions.length}
        <div class="side">
          {#if headings.length}<nav aria-label="On this page"><h3>On this page</h3>{@render contents()}</nav>{/if}
          {#if mentions.length}<section aria-label="Records on this page"><h3>Records on this page</h3>{@render records()}</section>{/if}
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .reader { container-type: inline-size; max-width: 1080px; margin: 0 auto; --text-size: 16px; --text-leading: 1.7; }
  .back { margin: -8px 0 8px -12px; min-height: 36px; color: var(--muted); }
  h2 { font-size: 30px; line-height: 1.25; margin: 0 0 10px; overflow-wrap: anywhere; }
  h2:focus { outline: none; }
  .meta { display: flex; flex-wrap: wrap; gap: 4px 18px; align-items: baseline; margin: 0; font-size: 14px; color: var(--muted); }
  .source { margin-top: 4px; font-size: 13.5px; }
  .path { overflow-wrap: anywhere; }
  .compare { display: inline-flex; align-items: center; gap: 10px; margin-top: 14px; font-size: 14px; color: var(--muted); max-width: 100%; }
  .compare select { width: auto; min-width: 0; min-height: 36px; color: var(--text); }
  header { padding-bottom: 20px; border-bottom: 1px solid var(--border); margin-bottom: 24px; }
  .notice { position: sticky; top: 0; z-index: 3; }
  .notice p { margin: 0 0 20px; padding: 10px 14px; background: var(--code-bg); border: 1px solid var(--border); border-radius: 10px; overflow-wrap: anywhere; }
  .columns { display: grid; grid-template-columns: minmax(0, 72ch) 210px; gap: 48px; justify-content: space-between; }
  .columns.alone { grid-template-columns: minmax(0, 72ch); }
  .text { min-width: 0; }
  .text :global(.md h1) { font-size: 24px; border: none; margin: 1.6em 0 0.5em; }
  .text :global(.md h2) { font-size: 21px; border: none; margin: 1.7em 0 0.5em; }
  .text :global(.md h3) { font-size: 18px; margin: 1.5em 0 0.4em; }
  .text :global(.md :is(h1, h2, h3, h4, h5, h6)) { scroll-margin-top: 20px; outline-offset: 4px; }
  .text :global(.md :is(h1, h2, h3, h4, h5, h6):focus) { outline: none; }
  .text :global(.md :is(h1, h2, h3):first-child) { margin-top: 0; }
  .text :global(.md table) { display: block; overflow-x: auto; max-width: 100%; }
  .text :global(.md a) { text-decoration: underline; text-underline-offset: 3px; border-radius: 3px; }
  .text :global(.md a[role="link"]) { cursor: pointer; }
  .text :global(.md a:focus-visible) { outline: 2px solid var(--accent); outline-offset: 2px; }
  figure { margin: 24px 0; }
  figure button { display: block; width: 100%; height: clamp(200px, 48cqw, 440px); padding: 0; border-radius: 14px; overflow: hidden; }
  figcaption { font-size: 14px; color: var(--muted); margin-top: 8px; }
  .absent { font-size: 14.5px; color: var(--muted); padding: 14px 16px; border: 1px dashed var(--border); border-radius: 10px; overflow-wrap: anywhere; }
  .side { position: sticky; top: 4px; align-self: start; max-height: calc(100vh - 200px); overflow: auto; margin-left: -12px; padding: 2px 2px 2px 12px; }
  h3 { font-size: 13.5px; font-weight: 600; color: var(--muted); margin: 0 0 8px; }
  .side section { margin-top: 32px; }
  ul { list-style: none; margin: 0; padding: 0; }
  li { font-size: 14.5px; }
  li button { border: none; background: none; text-align: left; padding: 6px 10px; margin-left: calc(var(--depth, 0) * 12px - 10px); border-radius: 7px; line-height: 1.4; max-width: 100%; overflow-wrap: anywhere; }
  li button.here { background: var(--selected); font-weight: 600; }
  li :global(.basis) { display: block; margin-top: -2px; white-space: normal; }
  .more { margin-left: -12px; }
  .narrow { display: none; }
  .diff { font-size: 15px; line-height: 1.65; }
  .sum { margin: 0 0 18px; }
  .sum strong { font-weight: 600; }
  .line { display: grid; grid-template-columns: 26px minmax(0, 1fr); padding: 2px 12px 2px 0; border-left: 3px solid transparent; white-space: pre-wrap; overflow-wrap: anywhere; }
  .sign { text-align: center; font-weight: 700; }
  .added { background: color-mix(in srgb, var(--ok) 11%, transparent); border-left-color: var(--ok); }
  .removed { background: color-mix(in srgb, var(--bad) 9%, transparent); border-left: 3px dashed var(--bad); }
  .line b { font-weight: 700; text-decoration: underline; text-underline-offset: 3px; }
  .removed b { text-decoration: line-through; }
  .hidden { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  summary { cursor: pointer; padding: 8px 0; font-size: 14px; color: var(--muted); }
  .diff details { margin: 6px 0; }
  @container (max-width: 720px) {
    .columns, .columns.alone { grid-template-columns: minmax(0, 1fr); }
    .side { display: none; }
    .narrow { display: block; margin-bottom: 20px; }
    .after { margin-top: 36px; padding-top: 20px; border-top: 1px solid var(--border); }
    h2 { font-size: 25px; }
    li button { min-height: 40px; }
  }
</style>
