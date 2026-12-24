<script lang="ts">
  import { automatic, deniedBy, profiles, standardModel, usable, type Model, type Policy, type Provider } from "./orchestration";

  let { policy: p, models, provider, change }: {
    policy: Policy;
    models: Model[];
    provider?: Provider;
    change: (policy: Policy) => void;
  } = $props();

  function patch(fields: Partial<Policy>) {
    const next = { ...p, ...fields };
    for (const key of Object.keys(next) as (keyof Policy)[]) {
      if (next[key] === undefined) delete next[key];
    }
    change(next);
  }

  const ids = $derived([...new Set(models.map(m => m.id))]);
  const choices = $derived(models.filter(m => usable(m, models)));
  // A generic `opus` reads as the standard Opus ID, except in a Codex policy.
  const named = (id: string) => provider === "codex" || p.provider === "codex" ? id : standardModel(id);
  const denied = (id: string) => deniedBy(p, id, provider);
  // A saved generic `opus` routes as the standard Opus ID (unless the policy is Codex's).
  const exact = $derived(p.model && named(p.model));
  const efforts = $derived([...new Set(choices.filter(m => !exact || exact === m.id).flatMap(m => m.efforts))]);
  function supported(id: string) {
    return choices.some(m => m.id === id);
  }

  const lists = { preferred: "Preferred", fallbacks: "Fallbacks", denied: "Denied" };
  type List = keyof typeof lists;
  function order(key: List, items: string[]) {
    patch({ [key]: items.length ? items : undefined });
  }
  function moveUp(key: List, i: number) {
    const items = [...p[key]!];
    [items[i - 1], items[i]] = [items[i], items[i - 1]];
    order(key, items);
  }
</script>

<div class="fields">
  <label>Profile
    <select value={p.profile ?? ""} onchange={e => patch({ profile: e.currentTarget.value || undefined })}>
      <option value="">Inherit</option>
      {#if p.profile && !profiles.some(x => x === p.profile)}<option disabled value={p.profile}>{p.profile} (unsupported)</option>{/if}
      {#each profiles as profile}<option value={profile}>{profile[0].toUpperCase() + profile.slice(1)}</option>{/each}
    </select>
  </label>
  {#if !provider || p.provider}
    <label>Restrict to provider
      <select value={p.provider ?? ""} onchange={e => patch({ provider: (e.currentTarget.value || undefined) as Provider | undefined })}>
        <option value="">Inherit</option>
        <option value="claude" disabled={provider === "codex"}>Claude</option>
        <option value="codex" disabled={provider === "claude"}>Codex</option>
      </select>
    </label>
  {/if}
  <label>Model
    <select value={p.model ?? ""} onchange={e => patch({ model: e.currentTarget.value || undefined, ...(!e.currentTarget.value && { pinned: undefined }) })}>
      <option value="">Automatic / inherit</option>
      {#if p.model && !ids.includes(p.model)}<option disabled value={p.model}>{p.model}{exact !== p.model && supported(exact!) ? " (" + exact + ")" : " (unavailable)"}</option>{/if}
      {#each ids as id}
        <option value={id} disabled={!supported(id) || denied(id)}>{id}{!supported(id) ? " (unavailable)" : denied(id) ? " (denied)" : ""}</option>
      {/each}
    </select>
  </label>
  <label>Effort
    <select value={p.effort ?? ""} onchange={e => patch({ effort: e.currentTarget.value || undefined })}>
      <option value="">Inherit</option>
      {#if p.effort && !efforts.includes(p.effort)}<option disabled value={p.effort}>{p.effort} (unsupported)</option>{/if}
      {#each efforts as effort}<option value={effort}>{effort}</option>{/each}
    </select>
  </label>
  <label>Speed
    <select value={p.speed ?? ""} onchange={e => patch({ speed: e.currentTarget.value || undefined })}>
      <option value="">Inherit (standard by default)</option>
      <option value="standard">Standard</option>
      <option value="fast" disabled>Fast (unsupported)</option>
      {#if p.speed && !["standard", "fast"].includes(p.speed)}<option value={p.speed} disabled>{p.speed} (unsupported)</option>{/if}
    </select>
  </label>
</div>
{#if !provider && p.provider}
  <div class="small muted">This provider also becomes the default for delegated workers when the coordinator omits a provider.</div>
{/if}
<label class="row"><input type="checkbox" checked={!!p.pinned} disabled={!p.model && !p.pinned} onchange={e => patch({ pinned: e.currentTarget.checked || undefined })} /> Pin the requested model</label>
<div class="small muted">
  {#if !choices.length}No supported models reported. {/if}
  Only verified options are selectable. Fast mode on Claude requires credits and is disabled.
</div>
<details open={!!(p.preferred?.length || p.fallbacks?.length || p.denied?.length)}>
  <summary>Routing order and restrictions</summary>
  <p class="small muted">Add models in priority order. Denied models must stay out of both lists.</p>
  {#each Object.keys(lists) as name}
    {@const key = name as List}
    {@const items = p[key] ?? []}
    <div class="list">
      <label>{lists[key]}
        <select aria-label={"Add to " + lists[key]} value="" onchange={e => {
          order(key, [...items, e.currentTarget.value]);
          e.currentTarget.value = "";
        }}>
          <option value="" disabled>Add a model…</option>
          {#each ids as id}
            <option value={id} disabled={items.includes(id) || (key !== "denied" && (items.map(named).includes(id) || !choices.some(m => m.id === id && automatic(m)) || denied(id)))}>{id}</option>
          {/each}
        </select>
      </label>
      <div>
        {#each items as id, i}
          <div class="row small">
            <span class="grow">{id}{key === "denied" ? "" : !supported(named(id)) ? " (unavailable)" : denied(named(id)) ? " (denied)" : named(id) !== id ? " (" + named(id) + ")" : ""}</span>
            {#if key !== "denied" && i > 0}
              <button class="ghost" aria-label={"Move " + id + " up in " + lists[key]} onclick={() => moveUp(key, i)}>Move up</button>
            {/if}
            <button class="ghost" aria-label={"Remove " + id + " from " + lists[key]} onclick={() => order(key, items.filter((_, n) => n !== i))}>Remove</button>
          </div>
        {/each}
      </div>
    </div>
  {/each}
</details>

<style>
  .fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 180px), 1fr)); gap: 10px; }
  .list { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 210px), 1fr)); align-items: end; gap: 8px 16px; margin-top: 8px; }
  label { min-width: 0; }
  select { display: block; margin-top: 4px; }
  summary { cursor: pointer; font-weight: 600; }
  button { padding-inline: 6px; }
  p { margin: 4px 0; }
</style>
