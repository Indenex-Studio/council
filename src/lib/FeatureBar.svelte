<script lang="ts">
  // Above a conversation: the feature it belongs to, with everyone on it, its review, pull request and design docs.
  import { api } from "./api.svelte";
  import { chat } from "./chat.svelte";
  import { features, openCard, openDoc, openPart, planShown } from "./features.svelte";
  import { workerStatus } from "./projects.svelte";
  import { reviewTitle } from "./reviewers";
  import { app } from "./state.svelte";
  import { openWorker } from "./threadLinks";

  let { id, projectId }: { id: string; projectId: string } = $props();
  const f = $derived(features.projectId === projectId ? features.of(id) : undefined);
  const crew = $derived(f ? [...f.workers, ...f.reviewers] : []);
  // A worker alone, with nothing planned, reviewed or handed in, says it all itself.
  const useful = $derived(!!f && (!!f.card || !!f.deliverable || crew.length > 1 || f.pulls.length > 0));
  /** On a phone the facts are behind one button: the conversation needs the room. */
  let unfolded = $state(false);
  type Fact = "crew" | "review" | "pull" | "docs";
  let open = $state<Fact | null>(null);

  const count = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
  const reviewed = $derived.by(() => {
    const d = f?.deliverable;
    if (d) return d.review[0].toUpperCase() + d.review.slice(1);
    const r = f?.reviewers.find(t => workerStatus(t, chat.now).label !== "Saved history") ?? f?.reviewers[0];
    return r ? `T${r.number} · ${workerStatus(r, chat.now).label}` : "No review yet";
  });
  const facts = $derived<[Fact, string, string][]>(!f ? [] : [
    ["crew", "Workers", String(crew.length)],
    ["review", "Review", reviewed],
    ["pull", "Pull request", f.pulls.length ? f.pulls.map(u => "#" + u.split("/").at(-1)).join(", ") : "None yet"],
    ...(features.plan?.board ? [["docs", "Design docs", f.docs.some(d => d.behind !== null) ? `${f.docs.length}, to be checked` : String(f.docs.length)] as [Fact, string, string]] : []),
  ]);
  const github = (url: string) => void api.openGithub(url).catch(e => (app.error = String(e)));
</script>

{#if f && useful}
  <section class="feature" aria-label="Feature">
    <div class="line" class:unfolded>
      <div class="names">
        {#if f.place}
          {@const place = f.place}
          <span class="path">{#each place.above as a}{a}{" › "}{/each}{#if planShown(projectId)}<button class="link" title="Open it in the design tree" onclick={() => openPart(projectId, place)}>{place.part.title}</button>{:else}{place.part.title}{/if}</span>
        {/if}
        {#if f.card}<strong>{f.title}</strong>{/if}
      </div>
      <button class="fold" aria-expanded={unfolded} onclick={() => { unfolded = !unfolded; open = null; }}>Details <span aria-hidden="true">{unfolded ? "▾" : "▸"}</span></button>
      {#each facts as [key, name, value] (key)}
        <button class="fact" aria-expanded={open === key} onclick={() => (open = open === key ? null : key)}><span>{name}</span> {value}</button>
      {/each}
      {#if f.card && (planShown(projectId) || f.card.url)}<button class="link card" onclick={() => openCard(projectId, f)}>{f.card.number ? "#" + f.card.number : "Card"} {planShown(projectId) ? "on the board" : "on GitHub"}</button>{/if}
    </div>
    {#if open}
      <div class="more">
        {#if open === "crew"}
          {#each crew as t (t.id)}
            <button class="who" aria-current={t.id === id ? "true" : undefined} onclick={() => openWorker(t.id, projectId)}>
              <span>T{t.number} {reviewTitle(t.title)}</span><span class="muted">{f.reviewers.includes(t) ? "Reviewer · " : ""}{workerStatus(t, chat.now).label}</span></button>
          {/each}
        {:else if open === "review"}
          <p>{reviewed}{#if f.deliverable?.ready_sha}, handed in at <code>{f.deliverable.ready_sha.slice(0, 8)}</code>{/if}</p>
          {#each f.deliverable?.findings ?? [] as x (x.id)}<p><strong>{x.id}</strong> {x.problem}</p>{/each}
          {#each f.reviewers as t (t.id)}<button class="who" onclick={() => openWorker(t.id, projectId)}><span>T{t.number} {reviewTitle(t.title)}</span><span class="muted">{workerStatus(t, chat.now).label}</span></button>{/each}
        {:else if open === "pull"}
          {#each f.pulls as url (url)}<button class="who" onclick={() => github(url)}><span>#{url.split("/").at(-1)}</span><span class="muted">Open on GitHub</span></button>
          {:else}<p class="muted">{f.deliverable ? `Not opened: ${f.deliverable.publication}` : "Nobody has opened one."}</p>{/each}
        {:else}
          {#each f.docs as d (d.id)}<button class="who" disabled={!planShown(projectId)} onclick={() => openDoc(projectId, d.id)}><span>{d.title}</span><span class="muted">{d.behind !== null ? "To be checked" : `Version ${d.version}`}</span></button>
          {:else}<p class="muted">No design doc is linked to {f.card ? "its card" : "it. It has no card on the board"}.</p>{/each}
        {/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  .feature { flex: none; padding: 8px 20px; border-bottom: 1px solid var(--border); background: var(--bg); font-size: 13px; }
  .line { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 6px; }
  .names { flex: 1 1 200px; min-width: 0; display: grid; overflow-wrap: anywhere; line-height: 1.4; }
  .names strong { font-size: 14px; font-weight: 600; }
  .path { color: var(--muted); font-size: 12px; }
  button { min-height: 32px; border-color: transparent; background: none; text-align: left; }
  .fact { padding: 3px 9px; border-color: var(--border); background: var(--surface); }
  .fact span { color: var(--muted); }
  .fact[aria-expanded="true"] { border-color: var(--accent); }
  .link { min-height: 0; padding: 0; color: var(--accent); }
  .link:hover { background: none !important; text-decoration: underline; }
  .card { min-height: 32px; padding: 3px 4px; font-weight: 600; border-radius: 6px; }
  .fold { display: none; }
  .more { margin-top: 8px; padding: 4px 6px; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); max-height: 30vh; overflow: auto; }
  .more p { margin: 6px; overflow-wrap: anywhere; }
  .who { display: flex; justify-content: space-between; gap: 14px; width: 100%; padding: 4px 6px; }
  .who span:first-child { min-width: 0; overflow-wrap: anywhere; }
  .who span:last-child { flex: none; max-width: 50%; text-align: right; }
  .who[aria-current] { font-weight: 600; }
  @media (max-width: 760px) {
    .feature { padding: 4px 12px; }
    .names { flex: 1 1 0; }
    .names strong, .path { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .fold { display: block; flex: none; }
    .line:not(.unfolded) > :is(.fact, .card) { display: none; }
  }
</style>
