<script lang="ts">
  // One design on its way: its stage, what a person says about it, and what GitHub shows for each link.
  import { onMount, tick } from "svelte";
  import { api, type Project } from "../../lib/api.svelte";
  import Basis from "../../lib/design/Basis.svelte";
  import { STAGES, STAGE_HELP, blank, facts, linkProblem, readLink, reason, since, type Item, type Mismatch, type Staleness } from "../../lib/design/delivery";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { Evidence, StageData } from "../../lib/design/types";

  let { studio, project, item, old, notes, known, checking, saving, clock, onwrite, onforget }: {
    studio: Studio; project: Project; item: Item; old: Staleness | null; notes: Mismatch[]; known: ReadonlyMap<string, Evidence>;
    checking: boolean; saving: boolean; clock: number; onwrite: (part: Partial<StageData>) => Promise<void>; onforget: () => Promise<void>;
  } = $props();

  let heading = $state<HTMLElement>(), blockField = $state<HTMLInputElement>();
  onMount(() => heading?.focus({ preventScroll: true }));
  const reached = $derived(item.stage ? STAGES.indexOf(item.stage) : -1);

  // svelte-ignore state_referenced_locally
  let blocking = $state(!!item.blocked), why = $state(item.blocked), sure = $state(false);
  async function block(on: boolean) {
    blocking = on;
    if (on) { await tick(); blockField?.focus(); }
    else { why = ""; if (item.blocked) await onwrite({ blocked: "" }); }
  }
  async function review(box: HTMLInputElement) {
    await onwrite({ review: box.checked });
    box.checked = item.review; // Back to what is stored when saving failed.
  }
  let url = $state(""), wrong = $state("");
  const own = $derived(item.entry?.data.links ?? []);
  async function addLink(e: SubmitEvent) {
    e.preventDefault();
    wrong = linkProblem(url, project.github_repo, item.links.map(l => l.url)) ?? "";
    if (wrong) return;
    const next = url.trim();
    await onwrite({ links: [...own, next] });
    if (own.includes(next)) url = "";
  }
  let openFailed = $state("");
  const open = (link: string) => { openFailed = ""; void api.openGithub(link).catch(e => (openFailed = `The link didn't open: ${e}`)); };
</script>

<article>
  <header>
    <h2 tabindex="-1" bind:this={heading}>{item.title}</h2>
    <p class="muted">
      {#if item.kind}<span class="kind">{item.kind}</span>{/if}
      {#if item.exists}<button class="link" onclick={() => studio.openId(item.id)}>Open the design</button>{/if}
      {#if item.record?.state}<span>The files say: <Basis state={item.record.state} source={item.record.source} /></span>{/if}
    </p>
  </header>

  {#each notes as n (n.text)}<p class="note" class:unsure={!n.sure}>{n.text}</p>{/each}

  <section aria-labelledby="your-stage">
    <h3 id="your-stage">Your stage</h3>
    <ol class="steps">
      {#each STAGES as s, i}
        <li class:done={i < reached} class:here={i === reached}>
          <button aria-pressed={item.stage === s} disabled={saving} onclick={() => item.stage !== s && onwrite({ stage: s })}>
            <i aria-hidden="true"></i><strong>{s}</strong><small>{STAGE_HELP[s]}</small>
          </button>
        </li>
      {/each}
    </ol>
    {#if !item.stage}<p class="muted">Nobody has said where this stands. Choose a stage to follow it.</p>{/if}
  </section>

  <div class="sides">
    <section class="side" aria-labelledby="you-say">
      <h3 id="you-say">What you say</h3>
      {#if item.entry && item.stage}
        <p><strong>{item.stage}</strong><br /><span class="muted">Written by {item.entry.by}, {since(item.entry.updated_at, clock)}</span></p>
        {#if old}
          <div class="old" class:warn={old.stale}><p>{old.why}</p>
            {#if item.exists}<button disabled={saving} onclick={() => onwrite({})}>It's still right</button>{/if}</div>
        {/if}
        <label class="tick"><input type="checkbox" checked={item.review} disabled={saving} onchange={e => review(e.currentTarget)} /> Waiting for review</label>
        <label class="tick"><input type="checkbox" checked={blocking} disabled={saving} onchange={e => block(e.currentTarget.checked)} /> Blocked</label>
        {#if blocking}
          <form class="blocked" onsubmit={e => { e.preventDefault(); if (why.trim()) void onwrite({ blocked: why }); }}>
            <label for="blocked-why">What is it waiting for?</label>
            <input id="blocked-why" type="text" maxlength="300" bind:this={blockField} bind:value={why} />
            {#if why.trim() !== item.blocked}<button class="primary" disabled={saving || !why.trim()}>Save the reason</button>{/if}
          </form>
        {/if}
        <div class="forget">
          {#if sure}<span>Remove the stage, its flags and the links you added?</span>
            <button class="danger" disabled={saving} onclick={() => { sure = false; void onforget(); }}>Remove</button><button class="ghost" onclick={() => (sure = false)}>Keep</button>
          {:else}<button class="link" onclick={() => (sure = true)}>Remove my stage</button>{/if}
        </div>
      {:else}<p class="muted">Nothing yet.</p>{/if}
    </section>

    <section class="side" aria-labelledby="github-shows">
      <h3 id="github-shows">What GitHub shows</h3>
      {#each item.links as l (l.url)}
        {@const e = known.get(l.url)}
        <div class="evidence">
          <h4>{e?.title ?? l.note ?? l.label}</h4>
          <p class="muted">
            {#if readLink(l.url)}<button class="link" onclick={() => open(l.url)} title={l.url}>{l.label} on GitHub</button>{:else}<span class="address">{l.url}</span>{/if}
            {#if e?.title && l.note}<span>{l.note}</span>{/if}
          </p>
          {#if e && !blank(e)}
            <dl>{#each facts(e) as f}<div><dt>{f.label}</dt><dd class:unsure={!f.known}>{f.value}</dd></div>{/each}</dl>
            {#if e.release}<button class="link" onclick={() => open(e.release!.url)}>Open build {e.release.tag}</button>{/if}
            {#if e.message || e.access !== "ok"}<p class="unsure">{reason(e)}</p>{/if}
          {:else if e}<p class="unsure">Not known. {reason(e)}</p>
          {:else}<p class="unsure">{checking ? "Asking GitHub…" : "Not checked yet."}</p>{/if}
          {#if l.own}<button class="link quiet" disabled={saving} onclick={() => onwrite({ links: own.filter(u => u !== l.url) })}>Remove this link</button>{/if}
        </div>
      {:else}<p class="muted">No issue, pull request, commit or release is linked yet.</p>{/each}
      {#if openFailed}<p class="wrong" role="alert">{openFailed}</p>{/if}
      {#if item.stage}
        <form class="addlink" onsubmit={addLink}>
          <label for="delivery-link">Add a GitHub link</label>
          <div><input id="delivery-link" type="text" inputmode="url" autocomplete="off" spellcheck="false" bind:value={url} oninput={() => (wrong = "")} aria-invalid={!!wrong} aria-describedby={wrong ? "delivery-link-wrong" : undefined} placeholder="https://github.com/{project.github_repo ?? 'owner/repository'}/pull/…" />
            <button disabled={saving || !url.trim()}>Add</button></div>
          {#if wrong}<p class="wrong" id="delivery-link-wrong" role="alert">{wrong}</p>{/if}
        </form>
      {:else}<p class="muted">Choose a stage first, then you can add links of your own.</p>{/if}
    </section>
  </div>
</article>

<style>
  article { max-width: 1040px; margin: 18px auto 0; display: grid; gap: 26px; }
  header h2 { font-size: 28px; line-height: 1.25; margin: 0 0 6px; outline: none; overflow-wrap: anywhere; }
  header p { display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 20px; margin: 0; }
  .kind::first-letter { text-transform: uppercase; }
  .kind { display: inline-block; }
  h3 { font-size: 16px; margin: 0 0 14px; font-weight: 650; }
  p { margin: 0; }
  button:not(.link), input[type="text"] { min-height: 40px; border-radius: 10px; }
  .link { border: none; background: none; padding: 0; min-height: 0; color: var(--accent); text-align: left; text-decoration: underline; text-underline-offset: 3px; text-decoration-thickness: 1px; }
  .link:hover:not(:disabled) { background: none; text-decoration-thickness: 2px; }
  .note { padding: 14px 18px; border-radius: 12px; font-size: 16px; background: color-mix(in srgb, var(--warn) 11%, var(--surface)); border: 1px solid color-mix(in srgb, var(--warn) 34%, var(--border)); }
  .note + .note { margin-top: -14px; }
  .note.unsure { background: var(--code-bg); border-color: var(--border); }
  .unsure { color: var(--muted); font-style: italic; }

  .steps { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); }
  .steps li { position: relative; }
  /* The way so far is drawn in the text colour, the rest waits in the border colour. */
  .steps li + li::before { content: ""; position: absolute; top: 19px; right: 50%; width: 100%; height: 2px; background: var(--border); }
  .steps li.done::before, .steps li.here::before { background: var(--nav-active); }
  .steps button { position: relative; z-index: 1; display: grid; justify-items: center; gap: 3px; width: 100%; height: 100%; align-content: start; padding: 10px 6px; border: none; background: none; border-radius: 12px; text-align: center; opacity: 1; }
  .steps button:hover:not(:disabled) i { border-color: var(--accent); }
  .steps i { width: 20px; height: 20px; border-radius: 50%; border: 2px solid var(--border); background: var(--bg); margin-bottom: 6px; }
  .done i { background: var(--nav-active); border-color: var(--nav-active); }
  .here i { background: var(--nav-active); border-color: var(--nav-active); box-shadow: 0 0 0 4px var(--bg), 0 0 0 6px var(--nav-active); }
  .steps strong { font-weight: 550; color: var(--muted); }
  .here strong { color: var(--text); font-weight: 700; }
  .steps small { font-size: 13px; line-height: 1.4; color: var(--muted); }

  .sides { display: grid; grid-template-columns: minmax(0, 5fr) minmax(0, 7fr); gap: 20px; align-items: start; }
  .side { padding: 22px 24px; border-radius: 16px; background: var(--surface); border: 1px solid var(--border); display: grid; gap: 14px; }
  .side h3 { margin: 0; }
  .old { padding: 12px 14px; border-radius: 10px; background: var(--code-bg); display: grid; gap: 10px; justify-items: start; }
  .old.warn p { color: var(--warn); font-weight: 550; }
  .tick { display: flex; align-items: center; gap: 10px; min-height: 30px; cursor: pointer; }
  .tick input { width: 18px; height: 18px; accent-color: var(--accent); }
  .blocked, .addlink { display: grid; gap: 8px; justify-items: start; }
  .blocked { padding-left: 28px; margin-top: -6px; }
  .forget { display: flex; flex-wrap: wrap; gap: 8px 10px; align-items: center; border-top: 1px solid var(--border); padding-top: 14px; }
  .forget .link, .quiet { color: var(--muted); }
  .evidence { display: grid; gap: 8px; justify-items: start; padding-bottom: 18px; border-bottom: 1px solid var(--border); }
  h4 { margin: 0; font-size: 16px; font-weight: 600; overflow-wrap: anywhere; }
  .evidence p.muted { display: flex; flex-wrap: wrap; align-items: baseline; gap: 2px 14px; }
  .address { overflow-wrap: anywhere; }
  dl { margin: 2px 0; width: 100%; display: grid; gap: 5px; }
  dl div { display: grid; grid-template-columns: 140px minmax(0, 1fr); gap: 12px; }
  dt { color: var(--muted); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .addlink label { font-weight: 550; }
  .addlink div { display: flex; gap: 8px; width: 100%; }
  .wrong { color: var(--bad); }

  @container (max-width: 760px) { .sides { grid-template-columns: minmax(0, 1fr); } }
  @container (max-width: 480px) {
    article { gap: 22px; margin-top: 10px; }
    header h2 { font-size: 24px; }
    .steps { grid-template-columns: minmax(0, 1fr); }
    .steps li + li::before { top: -50%; left: 17px; right: auto; width: 2px; height: 100%; }
    .steps button { grid-template-columns: 20px auto minmax(0, 1fr); justify-items: start; align-items: center; gap: 14px; padding: 8px; min-height: 48px; text-align: left; }
    .steps i { margin: 0; }
    .side { padding: 18px 16px; }
    dl div { grid-template-columns: 116px minmax(0, 1fr); }
    .link { min-height: 32px; }
    button:not(.link), input[type="text"] { min-height: 44px; }
  }
</style>
