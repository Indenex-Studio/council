<script lang="ts">
  // Walks through a quest one choice at a time. Nothing here is saved or sent anywhere.
  import { tick } from "svelte";
  import { choices, flagName, isEnding, KINDS, type Index, type Step } from "../../lib/design/quests";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { QuestLink } from "../../lib/design/types";

  let { studio, ix, path, onchoose, onundo, onrestart }: { studio: Studio; ix: Index; path: Step[]; onchoose: (link: QuestLink) => void; onundo: () => void; onrestart: () => void } = $props();
  const at = $derived(path.at(-1)!);
  const node = $derived(ix.nodes.get(at.node)!);
  const options = $derived(choices(ix, path));
  const over = $derived(!options.length);
  let title = $state<HTMLElement>();
  async function then(run: () => void) { run(); await tick(); title?.focus(); }
</script>

<div class="play">
  <article>
    <p class="muted kind">{KINDS[node.kind]}</p>
    <h4 tabindex="-1" bind:this={title}>{node.title}</h4>
    <p class="text">{node.text ?? "No text has been written for this step yet."}</p>
    {#if at.gained.length}<p class="gain">You now have {at.gained.map(f => `“${flagName(f)}”`).join(", ")}.</p>{/if}
    {#if node.records?.length}<p class="linked"><span class="muted">In this step:</span> {#each node.records as id}{#if studio.record(id)}<button class="link" onclick={() => studio.openId(id)}>{studio.title(id)}</button>{:else}<span class="muted">{id} (not in the files)</span>{/if} {/each}</p>{/if}
    <ul class="choices">
      {#each options as c}
        <li><button class:open={c.open} disabled={!c.open} onclick={() => then(() => onchoose(c.link))}>{c.link.label ?? `Go on to ${c.to.title}`}</button>
          {#each c.closed as why}<p class="muted why">{why}</p>{/each}</li>
      {/each}
    </ul>
    {#if over}<p class="done" role="status">{isEnding(node) ? "The quest ends here." : "Nothing follows this step, and it isn't an ending."}</p>
    {:else if !options.some(o => o.open)}<p class="done bad" role="status">You are stuck: every choice is closed. Take a step back.</p>{/if}
    <div class="row"><button disabled={path.length < 2} onclick={() => then(onundo)}>Step back</button><button disabled={path.length < 2} onclick={() => then(onrestart)}>Start again</button></div>
  </article>
  <aside aria-label="Journal">
    <h4>Journal</h4>
    <ol>{#each path as s, i}<li aria-current={i === path.length - 1 ? "step" : undefined}>{#if s.link?.label}<span class="muted">{s.link.label}</span>{/if}<span>{ix.nodes.get(s.node)!.title}</span></li>{/each}</ol>
    <h4>What you have</h4>
    <p>{#if at.flags.length}{at.flags.map(flagName).join(", ")}{:else}<span class="muted">Nothing yet</span>{/if}</p>
  </aside>
</div>

<style>
  .play { display: grid; grid-template-columns: minmax(0, 1fr) 240px; border: 1px solid var(--border); border-radius: 16px; background: var(--surface); overflow: hidden; }
  article { padding: 26px 28px; }
  aside { padding: 24px; border-left: 1px solid var(--border); background: var(--bg); font-size: 14px; }
  .kind { margin: 0; font-size: 14px; }
  h4 { font-size: 22px; margin: 2px 0 10px; outline: none; }
  aside h4 { font-size: 15px; margin: 0 0 8px; }
  aside ol { margin: 0 0 20px; padding: 0 0 0 20px; display: grid; gap: 8px; }
  aside ol span { display: block; }
  aside [aria-current] { font-weight: 600; }
  aside p { margin: 0; }
  .text { font-size: 16px; line-height: 1.65; max-width: 60ch; margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  .gain { color: var(--ok); margin: 14px 0 0; }
  .linked { margin: 14px 0 0; }
  .link { border: none; background: none; padding: 0; margin-right: 8px; text-decoration: underline; text-underline-offset: 3px; }
  .choices { list-style: none; margin: 22px 0; padding: 0; display: grid; gap: 10px; max-width: 460px; }
  .choices button { width: 100%; min-height: 44px; text-align: left; border-radius: 11px; padding: 8px 16px; font-size: 15px; }
  .choices .open { border-color: var(--accent); }
  .why { margin: 4px 0 0 2px; font-size: 13.5px; }
  .done { font-weight: 600; }
  .bad { color: var(--bad); }
  @container (max-width: 760px) { .play { grid-template-columns: 1fr; } aside { border-left: none; border-top: 1px solid var(--border); } article { padding: 20px 18px; } }
</style>
