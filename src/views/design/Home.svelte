<script lang="ts">
  // The overview: where to continue, what waits for a decision, and what these files do and don't say.
  import type { Project } from "../../lib/api.svelte";
  import Basis from "../../lib/design/Basis.svelte";
  import Picture from "../../lib/design/Picture.svelte";
  import { awaiting } from "../../lib/design/decisions";
  import { saveText, fileName, missingFacts, notesJson, notesMarkdown, showcase } from "../../lib/design/notes";
  import { sections } from "../../lib/design/search";
  import { TABS, type Studio } from "../../lib/design/studio.svelte";
  import type { Entry, Page } from "../../lib/design/types";
  let { studio, project }: { studio: Studio; project: Project } = $props();

  const s = $derived(studio.snapshot);
  const known = (id: string) => studio.title(id) !== id;
  const plural = (n: number, one: string, many = one + "s") => `${n.toLocaleString()} ${n === 1 ? one : many}`;
  const longDay = (d: string | number | undefined) => { const t = d === undefined ? NaN : typeof d === "number" ? d : Date.parse(d); return Number.isNaN(t) ? typeof d === "string" ? d : "" : new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric", timeZone: typeof d === "string" ? "UTC" : undefined }); };
  const holds = $derived(s ? [[s.records.length, "record"], [s.pages.length, "page"], [s.media.length, "picture"], [s.quests.length, "quest"]].filter(([n]) => n).map(([n, w]) => plural(n as number, w as string)) : []);
  const pictures = $derived(s ? showcase(s) : []);
  const recent = $derived(studio.recent.filter(p => p.subject && known(p.subject)).slice(0, 5));
  const tabName = (tab: string) => TABS.find(([t]) => t === tab)?.[1] ?? "";
  const guides = $derived.by(() => {
    const pages = s?.pages ?? [], pinned = pages.filter(p => p.pinned);
    return { pinned: !!pinned.length, pages: (pinned.length ? pinned : pages).slice(0, 6) };
  });
  const opening = (p: Page) => { const t = sections(p.markdown, p.headings).find(x => x.text)?.text ?? ""; return t.length > 130 ? t.slice(0, 129).trimEnd() + "…" : t; };

  const waiting = $derived(awaiting(s, studio.state.entries));
  const SHOW = 5;
  const decide = (w: (typeof waiting)[number]) => studio.go({ tab: w.type === "media" ? "visuals" : "decisions", subject: w.id });

  const working = $derived((studio.entries("stage").filter(e => e.subject && e.data.stage !== "Released")).sort((a, b) => Number(!!b.data.blocked) - Number(!!a.data.blocked) || b.updated_at - a.updated_at));
  const notes = $derived([...studio.entries("note")].sort((a, b) => b.updated_at - a.updated_at));
  const missing = $derived(missingFacts(s?.records ?? []));

  let told = $state("");
  const info = () => ({ project: s?.project ?? project.name, label: s?.label ?? "", revision: s?.revision ?? "", title: (id: string) => studio.title(id) });
  async function save(kind: "md" | "json") {
    const text = kind === "md" ? notesMarkdown(notes, info()) : notesJson(notes, info());
    const name = fileName(info().project, kind);
    try { if (await saveText(name, text, kind === "md" ? "text/markdown" : "application/json")) told = `Saved as ${name}.`; }
    catch (e) { told = String(e); }
  }
  async function copy() {
    try { await navigator.clipboard.writeText(notesMarkdown(notes, info())); told = "All notes were copied as Markdown."; } catch { told = "The notes couldn't be copied. Save them as a file instead."; }
  }
  const open = (n: Entry<"note">) => { if (n.subject) studio.openId(n.subject); };
  const commits = $derived(Object.entries(s?.commits ?? {}));
</script>

{#if s}
<div class="home">
  <header class:pictured={pictures.length > 0}>
    <div class="intro">
      <h2>{s.project || s.label}</h2>
      {#if s.date}<p class="lead">{longDay(s.date)}</p>{/if}
      {#if holds.length}<p class="muted">{holds.length > 1 ? holds.slice(0, -1).join(", ") + " and " + holds.at(-1) : holds[0]}.</p>
      {:else}<p class="muted">These files hold no pages, items or pictures that Council can read.</p>{/if}
      {#if s.pages.length || s.records.length}<div class="doors">
        {#if s.pages.length}<button class="primary" onclick={() => studio.go({ tab: "library" })}>Read the library</button>{/if}
        {#if s.records.length}<button onclick={() => studio.go({ tab: "encyclopedia" })}>Browse the encyclopedia</button>{/if}
      </div>{/if}
    </div>
    {#if pictures.length}
      <div class="pictures n{pictures.length}">
        {#each pictures as m (m.id)}<button onclick={() => studio.go({ tab: "visuals", subject: m.id })} aria-label="Open {m.title}"><Picture {studio} media={m} /><span aria-hidden="true">{m.title}</span></button>{/each}
      </div>
    {/if}
  </header>

  {#if guides.pages.length}
    <section>
      <h3>{guides.pinned ? "Guides" : "Pages"}</h3>
      <div class="guides">
        {#each guides.pages as p (p.id)}<button onclick={() => studio.go({ tab: "library", subject: p.id })}><strong>{p.title}</strong><span>{opening(p)}</span><Basis state={p.state} /></button>{/each}
      </div>
    </section>
  {/if}

  <div class="columns">
    <div>
      <section>
        <h3>Waiting for your decision</h3>
        {#each waiting.slice(0, SHOW) as w (w.id)}
          <button class="item" onclick={() => decide(w)}><strong>{w.title}</strong><span>{w.text}</span></button>
        {:else}<p class="muted">Nothing is waiting for you.</p>{/each}
        {#if waiting.length > SHOW}<button class="link" onclick={() => studio.go({ tab: "decisions" })}>See all {waiting.length}</button>{/if}
      </section>
      <section>
        <h3>In progress</h3>
        {#each working.slice(0, SHOW) as e (e.id)}
          <button class="item" onclick={() => studio.go({ tab: "delivery", subject: e.subject })}><strong>{studio.title(e.subject!)}</strong><span>{e.data.stage}{e.data.blocked ? `. Blocked: ${e.data.blocked}` : e.data.review ? ", waiting for review" : ""}</span></button>
        {:else}<p class="muted">No work has a stage yet. Set one in Delivery.</p>{/each}
        {#if working.length > SHOW}<button class="link" onclick={() => studio.go({ tab: "delivery" })}>See all {working.length}</button>{/if}
      </section>
    </div>
    <div>
      {#if recent.length}
        <section>
          <h3>Continue where you were</h3>
          {#each recent as p (p.subject)}<button class="item" onclick={() => studio.go(p)}><strong>{studio.title(p.subject!)}</strong><span>{tabName(p.tab)}</span></button>{/each}
        </section>
      {/if}
      <section>
        <h3>Your notes</h3>
        {#each notes.slice(0, 3) as n (n.id)}
          <button class="item" onclick={() => open(n)}><strong>{n.subject ? studio.title(n.subject) : "General"}</strong><span class="note">{n.data.text}</span></button>
        {:else}<p class="muted">Open anything and write a note in the details beside it.</p>{/each}
        {#if notes.length}
          <div class="export"><span class="muted">{plural(notes.length, "note")}:</span><button class="link" onclick={() => save("md")}>Save as Markdown</button><button class="link" onclick={() => save("json")}>Save as JSON</button><button class="link" onclick={copy}>Copy</button></div>
        {/if}
        <p class="told" role="status">{told}</p>
      </section>
    </div>
  </div>

  {#if missing.records || s.problems.length}
    <section class="gaps">
      <h3>What the files don't say</h3>
      {#if missing.records}
        <p>{plural(missing.records, "record")} {missing.records === 1 ? "lacks" : "lack"} something a designer would look for. Council leaves these open and never fills them in.</p>
        {#each missing.facts.slice(0, 6) as f (f.name)}
          <details><summary>{f.name} <span class="muted">{f.ids.length === 1 ? studio.title(f.ids[0]) : plural(f.ids.length, "record")}</span></summary>
            <div class="names">{#each f.ids.slice(0, 40) as id}<button class="link" onclick={() => studio.openId(id)}>{studio.title(id)}</button>{/each}{#if f.ids.length > 40}<span class="muted">and {f.ids.length - 40} more</span>{/if}</div></details>
        {/each}
        {#if missing.facts.length > 6}<p class="muted rest">And {plural(missing.facts.length - 6, "other gap")}, shown with each record.</p>{/if}
      {/if}
      {#if s.problems.length}
        <details><summary>Files that were left out <span class="muted">{s.problems.length}</span></summary><ul>{#each s.problems.slice(0, 50) as p}<li>{p.path}: <span class="muted">{p.reason}</span></li>{/each}</ul></details>
      {/if}
    </section>
  {/if}

  <footer>
    From {s.label}{#if s.date}, a snapshot of {longDay(s.date)}{/if}.{#each commits as [name, sha]}{" "}{name}: commit {sha.slice(0, 9)}.{/each}
    Council reads its own copy and never changes the original files.
  </footer>
</div>
{/if}

<style>
  .home { container-type: inline-size; max-width: 1080px; margin: 0 auto; font-size: 15px; line-height: 1.6; }
  header { display: grid; gap: 28px; align-items: center; }
  header.pictured { grid-template-columns: minmax(240px, 5fr) 8fr; }
  h2 { font-size: 34px; line-height: 1.15; margin: 0 0 12px; overflow-wrap: anywhere; }
  .lead { font-size: 17px; margin: 0 0 4px; }
  .intro .muted { margin: 0; }
  .doors { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 22px; }
  .doors button { min-height: 42px; padding: 0 18px; border-radius: 12px; font-weight: 550; }
  .pictures { display: grid; gap: 10px; height: 320px; grid-template-columns: 1fr; }
  .pictures.n2 { grid-template-columns: 3fr 2fr; }
  .pictures.n3 { grid-template-columns: 2fr 1fr; grid-template-rows: 1fr 1fr; }
  .pictures.n3 button:first-child { grid-row: 1 / 3; }
  .pictures button { position: relative; padding: 0; border: none; border-radius: 16px; overflow: hidden; min-height: 0; min-width: 0; background: var(--code-bg); }
  .pictures button:focus-visible { outline-offset: 3px; }
  .pictures span { position: absolute; left: 8px; bottom: 8px; max-width: calc(100% - 16px); padding: 3px 10px; border-radius: 8px; background: var(--surface); color: var(--text); font-size: 13px; line-height: 1.4; text-align: left; }
  h3 { font-size: 18px; font-weight: 600; margin: 0 0 10px; }
  section { margin-top: 44px; }
  .guides { display: grid; grid-template-columns: repeat(auto-fit, minmax(230px, 1fr)); gap: 12px; }
  .guides button { display: flex; flex-direction: column; align-items: flex-start; gap: 6px; text-align: left; padding: 18px 20px; border-radius: 16px; background: var(--surface); }
  .guides button:hover { background: var(--selected); }
  .guides strong { font-size: 17px; font-weight: 600; line-height: 1.35; }
  .guides span { color: var(--muted); overflow-wrap: anywhere; }
  .guides :global(.basis) { margin-top: auto; padding-top: 4px; font-size: 13px; }
  .columns { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 0 clamp(28px, 6cqw, 56px); }
  .item { display: block; width: calc(100% + 24px); margin: 0 -12px; padding: 10px 12px; text-align: left; border: none; background: none; border-radius: 10px; }
  .item strong { display: block; font-weight: 600; overflow-wrap: anywhere; }
  .item span { display: block; color: var(--muted); font-size: 14px; overflow-wrap: anywhere; }
  .item .note { display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
  .link { border: none; background: none; padding: 4px 0; color: var(--accent); text-align: left; border-radius: 4px; }
  .link:hover:not(:disabled) { background: none; text-decoration: underline; text-underline-offset: 3px; }
  .export, .names { display: flex; flex-wrap: wrap; gap: 2px 18px; align-items: baseline; margin-top: 8px; }
  .told { min-height: 1.6em; margin: 2px 0 0; color: var(--muted); font-size: 14px; }
  .gaps { margin-top: 28px; padding-top: 32px; border-top: 1px solid var(--border); }
  .gaps p { margin: 0 0 10px; max-width: 68ch; }
  .rest { margin-top: 10px; }
  summary { cursor: pointer; padding: 7px 0; }
  summary .muted { margin-left: 10px; font-size: 14px; }
  .names { margin: 0 0 10px 18px; }
  ul { margin: 0 0 10px; padding-left: 34px; }
  li { overflow-wrap: anywhere; }
  footer { margin-top: 44px; font-size: 14px; color: var(--muted); }
  @container (max-width: 760px) {
    header.pictured { grid-template-columns: minmax(0, 1fr); }
    .pictures { height: 250px; }
  }
  @container (max-width: 620px) {
    .guides { grid-template-columns: minmax(0, 1fr); }
  }
  @container (max-width: 480px) {
    h2 { font-size: 28px; }
    .columns { grid-template-columns: minmax(0, 1fr); }
    section { margin-top: 36px; }
    .link { min-height: 36px; }
  }
</style>
