<script lang="ts">
  import { deniedBy, standardModel, usable, type Model, type Policy } from "./orchestration";

  let { policy, models, fields, change }: {
    policy: Policy; models: Model[]; fields: string[]; change: (policy: Policy) => void;
  } = $props();

  const roles = { coordinator: "Coordinator", worker: "Worker", reviewer: "Reviewer" };
  type Role = keyof typeof roles;
  const enabled = (key: keyof Policy) => fields.includes(key);
  const choices = $derived(models.filter(m => usable(m, models) && !deniedBy(policy, m.id)));
  const ids = $derived([...new Set(choices.map(m => m.id))]);
  const limits = { max_parallel: "Parallel workers", max_retries: "Retries per task" };

  function update<K extends keyof Policy>(key: K, value?: Policy[K]) {
    const next = { ...policy };
    if (value === undefined) delete next[key];
    else next[key] = value;
    change(next);
  }
  function setRole(role: Role, key: "model" | "effort", value: string) {
    const defaults = { ...policy.role_defaults };
    const route = { ...defaults[role] };
    if (value) route[key] = value;
    else delete route[key];
    if (Object.keys(route).length) defaults[role] = route;
    else delete defaults[role];
    update("role_defaults", Object.keys(defaults).length ? defaults : undefined);
  }
</script>

<details>
  <summary>Roles, reviews and scheduling</summary>
  <p class="small muted">These defaults keep existing permissions and review gates. Disabled controls are unsupported by this build.</p>
  {#each Object.keys(roles) as name}
    {@const role = name as Role}
    {@const route = policy.role_defaults?.[role]}
    {@const exact = route?.model && policy.provider !== "codex" ? standardModel(route.model) : route?.model}
    {@const efforts = [...new Set(choices.filter(m => !exact || m.id === exact).flatMap(m => m.efforts))]}
    <div class="fields">
      <label>{roles[role]} model
        <select value={route?.model ?? ""} disabled={!enabled("role_defaults")} onchange={e => setRole(role, "model", e.currentTarget.value)}>
          <option value="">Inherit</option>
          {#if route?.model && !ids.includes(route.model)}<option value={route.model} disabled>{route.model}{exact !== route.model && ids.includes(exact!) ? " (" + exact + ")" : " (unavailable)"}</option>{/if}
          {#each ids as id}<option value={id}>{id}</option>{/each}
        </select>
      </label>
      <label>{roles[role]} effort
        <select value={route?.effort ?? ""} disabled={!enabled("role_defaults")} onchange={e => setRole(role, "effort", e.currentTarget.value)}>
          <option value="">Inherit</option>
          {#if route?.effort && !efforts.includes(route.effort)}<option value={route.effort} disabled>{route.effort} (unsupported)</option>{/if}
          {#each efforts as effort}<option value={effort}>{effort}</option>{/each}
        </select>
      </label>
    </div>
  {/each}
  <div class="fields">
    <label>Review by another provider
      <select disabled={!enabled("cross_provider_review")} value={policy.cross_provider_review ?? ""}
        onchange={e => update("cross_provider_review", (e.currentTarget.value || undefined) as Policy["cross_provider_review"])}>
        <option value="">Inherit</option>
        <option value="off">No preference</option>
        <option value="prefer">Prefer</option>
        <option value="require">Require</option>
      </select>
    </label>
    <label>Review providers
      <select disabled={!enabled("review_providers")} value={(policy.review_providers ?? []).join()}
        onchange={e => update("review_providers", e.currentTarget.value ? e.currentTarget.value.split(",") as Policy["review_providers"] : undefined)}>
        <option value="">Inherit</option>
        <option value="claude,codex">Claude and Codex</option>
        <option value="claude">Claude only</option>
        <option value="codex">Codex only</option>
      </select>
    </label>
  </div>
  <div class="fields">
    {#each Object.keys(limits) as name}
      {@const key = name as keyof typeof limits}
      <label>{limits[key]}
        <input type="number" placeholder="Inherit" min="0" step="1" max={key === "max_parallel" ? 64 : undefined}
          disabled={!enabled(key)} value={policy[key] ?? ""}
          oninput={e => update(key, e.currentTarget.value || e.currentTarget.validity.badInput ? e.currentTarget.valueAsNumber : undefined)} />
      </label>
    {/each}
  </div>
</details>

<style>
  summary { cursor: pointer; font-weight: 600; }
  .fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 200px), 1fr)); margin-top: 8px; gap: 10px; }
  label { min-width: 0; }
  p { margin: 4px 0; }
  input, select { margin-top: 4px; display: block; }
</style>
