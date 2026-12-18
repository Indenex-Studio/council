<script lang="ts">
  // Settings → Devices → Runners: CI runner services on each computer; move them where you want them.
  import { onMount } from "svelte";
  import { app } from "./state.svelte";
  import { api, isRemote, type ComputerRunners } from "./api.svelte";
  import { autoClear } from "./flash.svelte";

  let list = $state<ComputerRunners[] | null>(null);
  let busy = $state<string | null>(null);
  let msg = $state<string | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  autoClear(() => msg, () => (msg = null));
  let rule = $state<{ rule: string; path: string } | null>(null);
  let patterns = $state("");
  let copied = $state(false);

  async function load() {
    try {
      list = await api.runnersOverview();
    } catch (e) {
      err = String(e);
    }
  }
  onMount(() => {
    patterns = (app.settings?.runner_units ?? []).join(", ");
    void load();
  });

  async function act(key: string, f: () => Promise<unknown>) {
    busy = key;
    err = null;
    try {
      const r = await f();
      if (typeof r === "string") msg = r;
      await load();
    } catch (e) {
      err = String(e);
    } finally {
      busy = null;
    }
  }
  const running = (c: ComputerRunners) => c.runners.filter((r) => r.state === "active" || r.state === "activating").length;
  const needsRule = $derived(!!list?.some((c) => c.runners.some((r) => !r.user)) || !!err?.includes("one-time rule"));
  async function showRule() {
    rule = await api.runnersRule();
  }
  async function copyRule() {
    if (!rule) return;
    try {
      await navigator.clipboard.writeText(rule.rule);
      copied = true;
      setTimeout(() => (copied = false), 1200);
    } catch {
      /* select it by hand */
    }
  }
  async function savePatterns() {
    await act("patterns", async () => {
      await api.runnersPatterns(patterns.split(",").map((p) => p.trim()).filter(Boolean));
      await app.load();
    });
  }
</script>

<p class="small muted">Your GitHub self-hosted runners (system or user services). Move them to the computer you're not using: Council starts them there and stops them everywhere else. Jobs already running finish first.</p>
{#if err}<div class="error-box small">{err}</div>{/if}
{#if msg}<div class="small ok">{msg}</div>{/if}
{#if !list}
  <p class="small muted">Looking…</p>
{:else}
  {#each list as c (c.device)}
    <div class="card comp">
      <div class="row">
        <strong class="grow">{c.label}</strong>
        {#if !c.error}<span class="small muted">{running(c)} of {c.runners.length} running</span>{/if}
      </div>
      <div class="row wrap btns">
        <button class="primary" onclick={() => act("move" + c.device, () => api.runnersMove(c.device))} disabled={!!busy || !!c.error || !c.runners.length} title="Start the runners here and stop them on your other computers">{busy === "move" + c.device ? "Moving…" : "Move runners here"}</button>
        <button onclick={() => act("stop" + c.device, () => api.runnersSet(c.device, false))} disabled={!!busy || !!c.error || !running(c)}>Stop all</button>
        <button onclick={() => act("start" + c.device, () => api.runnersSet(c.device, true))} disabled={!!busy || !!c.error || !c.runners.length}>Start all</button>
      </div>
      {#if c.error}<div class="small bad">{c.error}</div>
      {:else if !c.runners.length}<div class="small muted">No runner services match on this computer.</div>
      {:else}
        <div class="units small">
          {#each c.runners as r (r.unit + r.user)}
            <span class="unit" title="{r.user ? 'user' : 'system'} service · {r.state}"><span class="dot" class:on={r.state === "active"} class:failed={r.state === "failed"}></span>{r.unit.replace(/\.service$/, "").replace(/^actions\.runner\.[^.]+\./, "")}</span>
          {/each}
        </div>
      {/if}
    </div>
  {/each}
  <button class="ghost small" onclick={load} disabled={!!busy}>Refresh</button>
{/if}

{#if !isRemote}
  <div class="row small pats">
    <label for="rp">Runner services</label>
    <input id="rp" class="grow mono" type="text" bind:value={patterns} placeholder="actions.runner.*, hearthwood-d*" />
    {#if patterns !== (app.settings?.runner_units ?? []).join(", ")}<button onclick={savePatterns} disabled={!!busy}>Save</button>{/if}
  </div>
  {#if needsRule}
    <details class="card small rule" ontoggle={(e) => (e.currentTarget as HTMLDetailsElement).open && !rule && showRule()}>
      <summary>System services need a one-time rule</summary>
      <p>User services (like <code>hearthwood-d*</code>) work as they are. For system services (like <code>actions.runner.*</code>), this rule lets your user start and stop exactly those services without a password, and nothing else. Save it as root on each computer that has them:</p>
      {#if rule}
        <div class="row"><code class="grow">sudo tee {rule.path}</code><button class="ghost small" onclick={copyRule}>{copied ? "Copied" : "Copy the rule"}</button></div>
        <pre class="mono">{rule.rule}</pre>
        <p class="muted">Then paste the rule, press Ctrl+D, and it applies right away.</p>
      {/if}
    </details>
  {/if}
{/if}

<style>
  .comp { display: flex; flex-direction: column; gap: 6px; margin-bottom: 8px; }
  .btns { gap: 6px; }
  .btns button { padding: 3px 10px; }
  .units { display: flex; flex-wrap: wrap; gap: 4px 12px; }
  .unit { display: inline-flex; align-items: center; gap: 5px; font-family: var(--mono); font-size: 12px; }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--border); }
  .dot.on { background: var(--ok); }
  .dot.failed { background: var(--bad); }
  .ok { color: var(--ok); }
  .bad { color: var(--bad); }
  .pats { gap: 8px; margin: 10px 0; }
  .rule pre { white-space: pre-wrap; background: var(--code-bg); padding: 8px; border-radius: 6px; font-size: 11.5px; }
  .rule summary { cursor: pointer; font-weight: 600; }
</style>
