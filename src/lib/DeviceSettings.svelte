<script lang="ts">
  // Settings → Devices: other computers that run workers, and where new local work goes.
  import { ask } from "./ask";
  import { app } from "./state.svelte";
  import { projects } from "./projects.svelte";
  import { api, isRemote, type DeviceConfig, type DeviceHello } from "./api.svelte";
  import { autoClear } from "./flash.svelte";
  import RunnerSettings from "./RunnerSettings.svelte";

  let list = $state<DeviceConfig[]>([]);
  let dflt = $state("");
  let vis = $state("");
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let saved = $state(false);
  let checks = $state<Record<string, DeviceHello | string | "checking">>({});
  let cloning = $state<Record<string, boolean>>({});
  let fresh = $state({ name: "", host: "" });

  let loaded = $state(false);
  $effect(() => {
    if (app.settings && !loaded) {
      list = structuredClone($state.snapshot(app.settings.devices ?? []));
      dflt = app.settings.default_device ?? "";
      vis = app.settings.visual_device ?? "";
      loaded = true;
    }
  });
  const dirty = $derived(loaded && !!app.settings && (JSON.stringify(list) !== JSON.stringify(app.settings.devices ?? []) || dflt !== (app.settings.default_device ?? "") || vis !== (app.settings.visual_device ?? "")));

  async function save() {
    err = null;
    try {
      await api.devicesSet($state.snapshot(list), dflt, vis);
      await app.load();
      saved = true;
      setTimeout(() => (saved = false), 1500);
    } catch (e) {
      err = String(e);
    }
  }
  function add() {
    const name = fresh.name.trim().toLowerCase().replace(/[^a-z0-9-]/g, "-");
    if (!name || !fresh.host.trim()) return;
    list = [...list, { name, host: fresh.host.trim(), council: "", repos: {} }];
    fresh = { name: "", host: "" };
  }
  async function remove(i: number) {
    const device = list[i], n = device.name;
    if (!await ask(`Remove ${n}?`, { ok: "Remove", detail: "Workers already running there keep their worktrees.", danger: true })) return;
    list = list.filter(d => d !== device);
    if (dflt === n) dflt = "";
    if (vis === n) vis = "";
  }
  async function check(d: DeviceConfig) {
    checks[d.name] = "checking";
    try {
      checks[d.name] = await api.deviceCheck($state.snapshot(d));
    } catch (e) {
      checks[d.name] = String(e);
    }
  }
  async function clone(d: DeviceConfig, projectId: string) {
    const path = d.repos[projectId]?.trim();
    if (!path) return;
    cloning[d.name + projectId] = true;
    err = null;
    try {
      if (dirty) await save();
      await api.deviceClone(d.name, projectId, path);
    } catch (e) {
      err = String(e);
    } finally {
      cloning[d.name + projectId] = false;
    }
  }
  const PROGS = ["claude", "codex", "git", "gh"];
</script>

<p class="small muted">Run workers on your other computers: for example, play on the desktop while the laptop does the builds and tests. Council reaches them over <b>Tailscale SSH</b> and runs each worker's Claude or Codex there, in that computer's copy of the repo, with its own sign-ins. You keep using Council here as usual: the timeline, approvals and the coordinator work the same.</p>
{#if isRemote}
  <p class="small muted">Set up devices in Council on your computer.</p>
{:else}
  <details class="card how small">
    <summary>How to set up a computer</summary>
    <ol>
      <li>Install Council there too (the same way as here) and sign in to <code>claude</code>, <code>codex</code> and <code>gh</code> there.</li>
      <li>Turn on Tailscale SSH there: <code>sudo tailscale up --ssh</code>. (Both computers on your tailnet.)</li>
      <li>Add it below with its Tailscale name, press <b>Check</b>, then give each project's repo folder there (or <b>Clone from GitHub</b>).</li>
    </ol>
  </details>

  <h3>New local work runs on</h3>
  <div class="row wrap where" role="radiogroup" aria-label="Where new local workers run">
    <label class="opt" class:on={dflt === ""}><input type="radio" bind:group={dflt} value="" /> This computer</label>
    {#each list as d (d.name)}<label class="opt" class:on={dflt === d.name}><input type="radio" bind:group={dflt} value={d.name} /> {d.name}</label>{/each}
  </div>
  <p class="small muted">The coordinator follows this too (you can also just tell it "move my local work to the laptop"). Cloud workers aren't affected, and neither are the runners: they move only with <b>Move runners here</b> below.</p>

  <h3>Graphical work runs on</h3>
  <div class="row wrap where" role="radiogroup" aria-label="Where new graphical work runs">
    <label class="opt" class:on={vis === ""}><input type="radio" bind:group={vis} value="" /> This computer</label>
    {#each list as d (d.name)}<label class="opt" class:on={vis === d.name}><input type="radio" bind:group={vis} value={d.name} /> {d.name}</label>{/each}
  </div>
  <p class="small muted">Models, textures, animation, UI art and levels. They use that computer's apps (Blender, Godot…) and its own sign-ins and tools; their images still show up here.</p>

  <h3>Runners</h3>
  <RunnerSettings />

  <h3>Devices</h3>
  {#if err}<div class="error-box small">{err}</div>{/if}
  {#each list as d, i (d.name)}
    {@const c = checks[d.name]}
    <div class="card dev">
      <div class="row wrap">
        <strong class="grow">{d.name}</strong>
        <button onclick={() => check(d)} disabled={c === "checking"}>{c === "checking" ? "Checking…" : "Check"}</button>
        <button class="ghost danger" onclick={() => remove(i)}>Remove</button>
      </div>
      <div class="grid2 small">
        <label for="h-{d.name}">SSH address</label><input id="h-{d.name}" type="text" class="mono" bind:value={d.host} placeholder="laptop or laptop.tailnet.ts.net" />
        <label for="c-{d.name}">Council there</label><input id="c-{d.name}" type="text" class="mono" bind:value={d.council} placeholder="council (on its PATH)" />
      </div>
      {#if c && c !== "checking"}
        {#if typeof c === "string"}<div class="small bad">{c}</div>
        {:else}<div class="small ok">✓ Connected to <b>{c.host || d.name}</b> (Council {c.version}) · {#each PROGS as p (p)}<span class="prog" class:miss={!c.programs[p]}>{c.programs[p] ? "✓" : "✗"} {p}</span>{/each}</div>{/if}
      {/if}
      <div class="small muted repos-h">Each project's repo on {d.name}</div>
      {#each projects.list as p (p.id)}
        <div class="row small repo">
          <span class="pname">{p.name}</span>
          <input class="grow mono" type="text" value={d.repos[p.id] ?? ""} oninput={(e) => (d.repos = { ...d.repos, [p.id]: e.currentTarget.value })} placeholder="~/Hearthwood" aria-label="{p.name} repo folder on {d.name}" />
          {#if p.github_repo}<button onclick={() => clone(d, p.id)} disabled={!d.repos[p.id]?.trim() || cloning[d.name + p.id]} title="Clone {p.github_repo} into that folder on {d.name}">{cloning[d.name + p.id] ? "Cloning…" : "Clone from GitHub"}</button>{/if}
        </div>
      {/each}
    </div>
  {/each}
  <form class="row add small" onsubmit={(e) => { e.preventDefault(); add(); }}>
    <input type="text" bind:value={fresh.name} placeholder="Name (laptop)" aria-label="Device name" class="nm" />
    <input class="grow mono" type="text" bind:value={fresh.host} placeholder="Tailscale name (laptop)" aria-label="SSH address" />
    <button disabled={!fresh.name.trim() || !fresh.host.trim()}>Add device</button>
  </form>
  {#if dirty || saved}
    <div class="row"><span class="grow"></span>{#if saved}<span class="small ok">Saved</span>{/if}{#if dirty}<button class="primary" onclick={save}>Save devices</button>{/if}</div>
  {/if}
{/if}

<style>
  h3 { margin: 18px 0 6px; font-size: 14px; }
  .how ol { margin: 6px 0 0; padding-left: 1.3em; line-height: 1.6; }
  .how summary { cursor: pointer; font-weight: 600; }
  .where { gap: 8px; }
  .opt { display: flex; gap: 6px; align-items: center; border: 1px solid var(--border); border-radius: 999px; padding: 4px 12px; cursor: pointer; }
  .opt.on { border-color: var(--accent); background: var(--selected); }
  .dev { display: flex; flex-direction: column; gap: 8px; margin-bottom: 10px; }
  .grid2 { display: grid; grid-template-columns: 130px minmax(0, 1fr); gap: 6px 10px; align-items: center; }
  .repos-h { margin-top: 4px; }
  .repo { gap: 8px; }
  .pname { min-width: 110px; }
  .prog { margin-right: 8px; }
  .prog.miss { color: var(--bad); }
  .ok { color: var(--ok); }
  .bad { color: var(--bad); }
  .add { gap: 8px; margin-top: 6px; }
  .nm { width: 10rem; }
  .danger { color: var(--bad); }
</style>
