<script lang="ts">
  // One collapsed row for a run of tool calls: "Working… · Ran 5 commands, read 2 files", with the
  // current step while it runs. Click to see each step (and each step's input and output).
  import type { Item } from "./api.svelte";
  import { stepLine, summarize } from "./toolrun";

  let { tools, active = false }: { tools: Item[]; active?: boolean } = $props();
  let open = $state(false);
  let detail = $state<Record<string, boolean>>({});
  const running = $derived(active && tools.some((t) => t.status === "running"));
  const current = $derived([...tools].reverse().find((t) => t.status === "running") ?? tools.at(-1));
  const failed = $derived(tools.some((t) => t.status === "error"));
  function io(t: Item): string {
    const inp = t.data?.input;
    const i = !inp ? "" : typeof inp.command === "string" ? inp.command : JSON.stringify(inp, null, 2);
    const o = t.data?.output;
    return o !== undefined && o !== null && o !== "" ? `${i}\n\n${typeof o === "string" ? o : JSON.stringify(o, null, 2)}` : i;
  }
</script>

<div class="run" class:failed>
  <button class="ghost head" onclick={() => (open = !open)} aria-expanded={open}>
    <span class="ic" class:spin={running} aria-hidden="true">{running ? "" : failed ? "!" : "✓"}</span>
    <span class="what">{running ? "Working…" : "Worked"}</span>
    <span class="sum small muted">{summarize(tools)}</span>
    {#if running && current}<span class="now small muted mono">{stepLine(current)}</span>{/if}
    <span class="chev small muted">{open ? "▾" : "▸"}</span>
  </button>
  {#if open}
    <ol class="steps">
      {#each tools as t (t.id)}
        <li class:err={t.status === "error"}>
          <button class="ghost step small" onclick={() => (detail[t.id] = !detail[t.id])}>
            <span class="mono grow ell">{stepLine(t)}</span>
            <span class="muted">{t.status === "running" ? "running…" : t.status === "error" ? "failed" : ""}</span>
          </button>
          {#if detail[t.id]}<pre class="io">{io(t)}</pre>{/if}
        </li>
      {/each}
    </ol>
  {/if}
</div>

<style>
  .run { border-radius: 10px; }
  .head { display: flex; align-items: center; gap: 8px; width: 100%; text-align: left; padding: 5px 8px; border-radius: 10px; min-width: 0; }
  .head:hover { background: var(--hover); }
  .ic { width: 14px; height: 14px; flex: none; display: grid; place-items: center; font-size: 11px; color: var(--ok); }
  .failed .ic { color: var(--bad); font-weight: 700; }
  .spin { border: 2px solid var(--accent); border-top-color: transparent; border-radius: 50%; animation: s 0.9s linear infinite; }
  @keyframes s { to { transform: rotate(360deg); } }
  .what { font-weight: 600; flex: none; }
  .sum { min-width: 0; overflow-wrap: anywhere; }
  .now { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .chev { margin-left: auto; flex: none; }
  .steps { list-style: none; margin: 2px 0 6px 22px; padding: 0 0 0 10px; border-left: 2px solid var(--border); display: flex; flex-direction: column; gap: 1px; }
  .step { display: flex; gap: 8px; width: 100%; text-align: left; padding: 2px 6px; }
  .err .step { color: var(--bad); }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .grow { flex: 1; }
  .io { margin: 2px 0 6px; max-height: 320px; overflow: auto; font-size: 12px; background: var(--code-bg); padding: 8px 10px; border-radius: 6px; white-space: pre-wrap; }
</style>
