<script lang="ts">
  // One decision as it was made. It only shows, so there is nothing here to edit or delete.
  import type { Project } from "../../lib/api.svelte";
  import { projects } from "../../lib/projects.svelte";
  import { openWorker, targets, threadParts, threadsNamed } from "../../lib/threadLinks";
  import { earlier, SCOPES, stands, VERDICTS, type Decision, type History } from "../../lib/design/decisions";
  import { sendDecision } from "../../lib/design/sendDecision";
  import { shortHash } from "../../lib/design/gallery";
  import type { Studio } from "../../lib/design/studio.svelte";

  let { studio, project, decision: d, history: h, plain = false, onreplace, onshow }: {
    studio: Studio; project: Project; decision: Decision; history: History; /** Leave out what it is about. */ plain?: boolean;
    onreplace?: (d: Decision) => void; onshow?: (id: string) => void;
  } = $props();
  const media = $derived(d.media && studio.snapshot?.media.find(m => m.id === d.media!.id));
  const replacedBy = $derived(h.replacedBy.get(d.id) ?? []);
  const before = $derived(earlier(h, d));
  const about = $derived([...new Set([d.media?.id, d.subject, d.record])].filter((x): x is string => !!x));
  const known = (id: string) => studio.title(id) !== id;
  // A thread is named ("T12") or given by its ID. Only one that exists in this project becomes a link.
  const named = $derived(d.thread ? targets(threadsNamed(d.thread, project.id)) : new Map());
  const direct = $derived(d.thread ? (projects.threads[project.id] ?? []).find(t => t.id === d.thread!.trim()) : undefined);
  // Kept for this device only, so another one still offers to send it.
  const sent = $derived(studio.sent.includes(d.id));
  let sending = $state(false), told = $state(""), failed = $state("");
  async function send() {
    if (sending) return;
    sending = true;
    told = failed = "";
    try { told = await sendDecision(studio, project, d); } catch (e) { failed = `This wasn't sent. ${e instanceof Error ? e.message : e}`; } finally { sending = false; }
  }
  const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" });
  const line = (x: Decision) => `${VERDICTS[x.verdict]}${x.at ? ", " + day(x.at) : ""}${x.by ? ", " + x.by : ""}`;
</script>

<article class:old={!stands(h, d)} id="decision-{d.id}" tabindex="-1">
  <header>
    <strong class={d.verdict}>{VERDICTS[d.verdict]}</strong>
    <span>{SCOPES[d.scope]}</span>
    {#if !stands(h, d)}<span class="muted">Replaced</span>{/if}
    <span class="muted who">{d.by ?? "Name not recorded"}, {#if d.at}<time datetime={new Date(d.at).toISOString()} title={new Date(d.at).toLocaleString()}>{day(d.at)}</time>{:else}date not recorded{/if}</span>
  </header>
  {#if !plain}
    <p class="about">{#each about as id, i}{#if i}<span class="muted dot-between">·</span>{/if}{#if known(id)}<button class="link" onclick={() => studio.openId(id)}>{studio.title(id)}</button>{:else}<span class="muted">{id}, not in the open files</span>{/if}{/each}</p>
  {/if}
  <p class="reason">{d.reason || "No reason was written down."}</p>
  {#if d.alternatives || d.tradeoffs}
    <dl>
      {#if d.alternatives}<dt>Also considered</dt><dd>{d.alternatives}</dd>{/if}
      {#if d.tradeoffs}<dt>What it costs</dt><dd>{d.tradeoffs}</dd>{/if}
    </dl>
  {/if}
  <div class="foot muted">
    {#if d.media}
      <span>About version {shortHash(d.media.sha256)}{#if media && media.sha256 !== d.media.sha256}. <b>The file has changed since then.</b>{:else if !media}. This picture isn't in the open files.{/if}</span>
    {/if}
    {#if d.thread}<span>Discussed in {#if direct}<button class="link" onclick={() => openWorker(direct.id, project.id)}>T{direct.number} {direct.title}</button>{:else}{#each threadParts(d.thread) as p}{@const to = p.number === undefined ? undefined : named.get(p.number)}{#if to}<button class="link" title={to.title} onclick={() => openWorker(to.id, project.id)}>{p.text}</button>{:else}{p.text}{/if}{/each}{/if}</span>{/if}
    {#if h.circular.has(d.id)}<span>It is in a circle of decisions that replace each other, so none of them counts as replaced.</span>
    {:else if d.supersedes && !before.length}<span>It replaces a decision that isn't here ({d.supersedes}).</span>{/if}
    {#each before as x (x.id)}<span>Replaced <button class="link" onclick={() => onshow?.(x.id)}>{line(x)}</button></span>{/each}
    {#each replacedBy as x (x.id)}<span>Replaced by <button class="link" onclick={() => onshow?.(x.id)}>{line(x)}</button></span>{/each}
    {#if d.origin === "files"}<span>Came with the files{d.revision ? `, ${d.revision}` : ""}. It wasn't made in Council.</span>{/if}
    {#if sent && !told}<span>Sent to the project chat from this device.</span>{/if}
    {#if told}<span role="status">{told}</span>{/if}
    {#if failed}<b role="alert">{failed}</b>{/if}
  </div>
  {#if d.media && d.origin === "council" && !sent && stands(h, d) && project.coordinator_account_id}<button class="again" disabled={sending} onclick={send}>{sending ? "Sending…" : "Send to coordinator"}</button>{/if}
  {#if onreplace && stands(h, d) && !h.circular.has(d.id) && d.subject && (!d.media || media)}<button class="again" onclick={() => onreplace(d)}>{d.media ? "Look and decide again" : "Replace"}</button>{/if}
</article>

<style>
  article { position: relative; padding: 18px 20px; border: 1px solid var(--border); border-radius: 14px; background: var(--surface); }
  article:focus { outline: 2px solid var(--accent); outline-offset: 2px; }
  .old { background: transparent; }
  .old .reason, .old strong { color: var(--muted); }
  header { display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 12px; font-size: 14px; }
  strong { font-size: 16px; }
  .approve { color: var(--ok); } .reject { color: var(--bad); } .revise, .defer { color: var(--warn); }
  .who { margin-left: auto; }
  .about { margin: 8px 0 0; font-size: 14px; }
  .dot-between { margin: 0 8px; }
  .reason { margin: 8px 0 0; font-size: 15.5px; line-height: 1.6; max-width: 70ch; white-space: pre-wrap; overflow-wrap: anywhere; }
  dl { margin: 12px 0 0; display: grid; grid-template-columns: 130px minmax(0, 1fr); gap: 6px 14px; font-size: 14px; max-width: 80ch; }
  dt { color: var(--muted); } dd { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  .foot { display: flex; flex-direction: column; gap: 3px; margin-top: 12px; font-size: 13.5px; overflow-wrap: anywhere; }
  .foot b { color: var(--warn); font-weight: 600; }
  .link { border: none; background: none; padding: 0; text-align: left; text-decoration: underline; text-underline-offset: 3px; text-decoration-color: var(--border); }
  .link:hover { background: none; color: var(--accent); }
  .again { margin-top: 14px; border-radius: 9px; min-height: 34px; }
  @container (max-width: 640px) { article { padding: 16px; } dl { grid-template-columns: 1fr; gap: 2px; } dd + dt { margin-top: 8px; } .who { margin-left: 0; width: 100%; } }
</style>
